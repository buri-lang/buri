//! The JavaScript AST, its printer, and the minifier.
//!
//! The backend builds this tree rather than strings, so minification is a set
//! of passes over a real structure: dead code elimination by reachability,
//! constant folding, dead-branch removal, and identifier mangling with proper
//! scope analysis. The printer emits no whitespace it does not need and
//! inserts parentheses only where precedence requires them.

#![allow(
    clippy::arithmetic_side_effects,
    reason = "the counters here are a printer's indentation, a scope walk's \
              nesting depth and a rename counter, each decremented only by the \
              step that paired with an increment; the rest are byte positions \
              within a source this file is walking, every read of which goes \
              through a bounds check"
)]

use crate::compiler::semantics::types::Prim;
use crate::diagnostics::Invariant as _;
use crate::hash::{Map as HashMap, Set as HashSet};

use super::ident::{ident_byte, IDENT_START};

// ---------------------------------------------------------------------------
// The tree
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum VarKind {
    Const,
    Let,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Stmt {
    Var {
        kind: VarKind,
        name: String,
        init: Option<Expr>,
    },
    /// A function declaration. `is_async` is the `async` keyword, printed
    /// when the middle end says this instantiation can park; see
    /// [`Expr::Await`].
    Func {
        name: String,
        params: Vec<String>,
        body: Vec<Stmt>,
        is_async: bool,
    },
    Return(Option<Expr>),
    If {
        cond: Expr,
        then: Vec<Stmt>,
        else_: Vec<Stmt>,
    },
    While {
        cond: Expr,
        body: Vec<Stmt>,
    },
    Switch {
        disc: Expr,
        cases: Vec<(Option<Expr>, Vec<Stmt>)>,
    },
    Expr(Expr),
    Throw(Expr),
    Break,
    Continue,
    Block(Vec<Stmt>),
    /// `export default e`
    ExportDefault(Expr),
    /// Verbatim source, used for the runtime and for nothing else.
    Raw(String),
    /// One verbatim top-level declaration, named so that dead code
    /// elimination can drop it. This is how the hand-written runtime is
    /// tree-shaken: a program that never allocates a string never carries
    /// `$str_split`.
    RawDecl(&'static RuntimeDecl),
}

/// One top-level declaration of the hand-written runtime.
///
/// Built once per process and shared by every build. The identifiers its
/// source mentions are scanned once, the first time a build reaches it,
/// rather than by each minifier pass that needs them: the runtime is 340 KB
/// of text, and four passes per build used to rescan all of it. Most of it
/// is never reached, and so never scanned.
#[derive(Debug)]
pub struct RuntimeDecl {
    pub name: &'static str,
    pub src: &'static str,
    /// Each distinct identifier-shaped run in `src`, as a byte range, in the
    /// order it first appears.
    idents: std::sync::OnceLock<Box<[(u32, u32)]>>,
}

impl PartialEq for RuntimeDecl {
    fn eq(&self, other: &RuntimeDecl) -> bool {
        (&self.name, &self.src) == (&other.name, &other.src)
    }
}

impl Eq for RuntimeDecl {}

impl std::hash::Hash for RuntimeDecl {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        (&self.name, &self.src).hash(h);
    }
}

impl RuntimeDecl {
    pub fn new(name: &'static str, src: &'static str) -> RuntimeDecl {
        RuntimeDecl {
            name,
            src,
            idents: std::sync::OnceLock::new(),
        }
    }

    /// Every distinct identifier the source mentions.
    fn idents(&self) -> impl Iterator<Item = &str> {
        let idents = self.idents.get_or_init(|| {
            let mut seen: HashSet<&str> = HashSet::default();
            let mut idents = Vec::new();
            for (start, ident) in raw_ident_runs(self.src) {
                if seen.insert(ident) {
                    // The runtime is a few hundred kilobytes, far inside `u32`.
                    idents.push((start as u32, (start + ident.len()) as u32));
                }
            }
            idents.into_boxed_slice()
        });
        idents
            .iter()
            .filter_map(|&(start, end)| self.src.get(start as usize..end as usize))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Lt,
    Le,
    Gt,
    Ge,
    StrictEq,
    StrictNe,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    UShr,
    And,
    Or,
    In,
}

impl BinOp {
    fn text(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Rem => "%",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::StrictEq => "===",
            BinOp::StrictNe => "!==",
            BinOp::BitAnd => "&",
            BinOp::BitOr => "|",
            BinOp::BitXor => "^",
            BinOp::Shl => "<<",
            BinOp::Shr => ">>",
            BinOp::UShr => ">>>",
            BinOp::And => "&&",
            BinOp::Or => "||",
            BinOp::In => " in ",
        }
    }

    /// Higher binds tighter.
    fn prec(self) -> u8 {
        match self {
            BinOp::Or => 3,
            BinOp::And => 4,
            BinOp::BitOr => 5,
            BinOp::BitXor => 6,
            BinOp::BitAnd => 7,
            BinOp::StrictEq | BinOp::StrictNe => 8,
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::In => 9,
            BinOp::Shl | BinOp::Shr | BinOp::UShr => 10,
            BinOp::Add | BinOp::Sub => 11,
            BinOp::Mul | BinOp::Div | BinOp::Rem => 12,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum UnOp {
    Neg,
    Not,
    BitNot,
    TypeOf,
    Void,
}

impl UnOp {
    fn text(self) -> &'static str {
        match self {
            UnOp::Neg => "-",
            UnOp::Not => "!",
            UnOp::BitNot => "~",
            UnOp::TypeOf => "typeof ",
            UnOp::Void => "void ",
        }
    }
}

/// A number literal's value. Two are equal, and hash alike, when their bits
/// are, so `0` and `-0` stay apart, and every `NaN` is one value, as it is
/// once printed.
#[derive(Clone, Copy, Debug)]
pub struct F64(pub f64);

impl F64 {
    fn bits(self) -> u64 {
        if self.0.is_nan() {
            f64::NAN.to_bits()
        } else {
            self.0.to_bits()
        }
    }
}

impl PartialEq for F64 {
    fn eq(&self, other: &F64) -> bool {
        self.bits() == other.bits()
    }
}

impl Eq for F64 {}

impl std::hash::Hash for F64 {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        self.bits().hash(h);
    }
}

#[derive(Debug, PartialEq, Eq, Hash)]
pub enum Expr {
    Num(F64),
    /// Emitted with an `n` suffix. `Int` is `I64` on every target, so ordinary
    /// integer code lands here (.notes/resolved-questions.md).
    BigInt(String),
    Str(String),
    Bool(bool),
    Null,
    Undefined,
    Ident(String),
    Array(Vec<Expr>),
    Object(Vec<(String, Expr)>),
    /// `obj.prop`
    Member {
        obj: Box<Expr>,
        prop: String,
    },
    /// `obj[i]`
    Index {
        obj: Box<Expr>,
        index: Box<Expr>,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<Expr>,
    },
    Unary {
        op: UnOp,
        operand: Box<Expr>,
    },
    Binary {
        op: BinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    Cond {
        test: Box<Expr>,
        cons: Box<Expr>,
        alt: Box<Expr>,
    },
    Assign {
        target: Box<Expr>,
        value: Box<Expr>,
    },
    Arrow {
        params: Vec<String>,
        body: Box<Expr>,
        is_async: bool,
    },
    /// An arrow whose body is a block, for anything that needs statements.
    ArrowBlock {
        params: Vec<String>,
        body: Vec<Stmt>,
        is_async: bool,
    },
    /// `await e`.
    ///
    /// A function this backend prints `async` returns a promise whether or
    /// not its body ever waits, so every call to one is awaited. On a value
    /// that is not a promise `await` resolves in a microtask and observes
    /// nothing, which is what makes the transform inert until the host bodies
    /// underneath it become asynchronous.
    Await(Box<Expr>),
    /// An immediately-invoked arrow, which is how a block-valued expression is
    /// spelled where JavaScript wants an expression.
    Seq(Vec<Expr>),
    Spread(Box<Expr>),
}

/// Written out rather than derived so the profile can count each node copied:
/// a copy of the rest of a tree at each of its nodes is `n²`.
impl Clone for Expr {
    fn clone(&self) -> Expr {
        crate::profile::work(crate::profile::Work::JsNodesCopied, 1);
        match self {
            Expr::Num(F64(n)) => Expr::Num(F64(*n)),
            Expr::BigInt(s) => Expr::BigInt(s.clone()),
            Expr::Str(s) => Expr::Str(s.clone()),
            Expr::Bool(b) => Expr::Bool(*b),
            Expr::Null => Expr::Null,
            Expr::Undefined => Expr::Undefined,
            Expr::Ident(s) => Expr::Ident(s.clone()),
            Expr::Array(es) => Expr::Array(es.clone()),
            Expr::Object(fields) => Expr::Object(fields.clone()),
            Expr::Member { obj, prop } => Expr::Member {
                obj: obj.clone(),
                prop: prop.clone(),
            },
            Expr::Index { obj, index } => Expr::Index {
                obj: obj.clone(),
                index: index.clone(),
            },
            Expr::Call { callee, args } => Expr::Call {
                callee: callee.clone(),
                args: args.clone(),
            },
            Expr::Unary { op, operand } => Expr::Unary {
                op: *op,
                operand: operand.clone(),
            },
            Expr::Binary { op, lhs, rhs } => Expr::Binary {
                op: *op,
                lhs: lhs.clone(),
                rhs: rhs.clone(),
            },
            Expr::Cond { test, cons, alt } => Expr::Cond {
                test: test.clone(),
                cons: cons.clone(),
                alt: alt.clone(),
            },
            Expr::Assign { target, value } => Expr::Assign {
                target: target.clone(),
                value: value.clone(),
            },
            Expr::Arrow {
                params,
                body,
                is_async,
            } => Expr::Arrow {
                params: params.clone(),
                body: body.clone(),
                is_async: *is_async,
            },
            Expr::ArrowBlock {
                params,
                body,
                is_async,
            } => Expr::ArrowBlock {
                params: params.clone(),
                body: body.clone(),
                is_async: *is_async,
            },
            Expr::Await(e) => Expr::Await(e.clone()),
            Expr::Seq(es) => Expr::Seq(es.clone()),
            Expr::Spread(e) => Expr::Spread(e.clone()),
        }
    }
}

impl Expr {
    pub fn call(callee: Expr, args: Vec<Expr>) -> Expr {
        Expr::Call {
            callee: Box::new(callee),
            args,
        }
    }

    pub fn member(obj: Expr, prop: &str) -> Expr {
        Expr::Member {
            obj: Box::new(obj),
            prop: prop.to_string(),
        }
    }

    pub fn index(obj: Expr, index: Expr) -> Expr {
        Expr::Index {
            obj: Box::new(obj),
            index: Box::new(index),
        }
    }

    /// Simplifies as it builds, so the backend gets the peepholes without
    /// asking and the folder has one place to call. See `simplify_bin`.
    pub fn bin(op: BinOp, lhs: Expr, rhs: Expr) -> Expr {
        simplify_bin(op, Box::new(lhs), Box::new(rhs))
    }

    pub fn un(op: UnOp, operand: Expr) -> Expr {
        simplify_un(op, Box::new(operand))
    }

    pub fn cond(test: Expr, cons: Expr, alt: Expr) -> Expr {
        simplify_cond(Box::new(test), Box::new(cons), Box::new(alt))
    }

    pub fn ident(name: impl Into<String>) -> Expr {
        Expr::Ident(name.into())
    }

    /// `await e`, folded through a nested `await` so the printer never emits
    /// `await await`.
    pub fn awaited(e: Expr) -> Expr {
        match e {
            Expr::Await(_) => e,
            _ => Expr::Await(Box::new(e)),
        }
    }

    fn prec(&self) -> u8 {
        match self {
            Expr::Seq(_) => 0,
            Expr::Arrow { .. } | Expr::ArrowBlock { .. } | Expr::Assign { .. } => 1,
            Expr::Cond { .. } => 2,
            Expr::Binary { op, .. } => op.prec(),
            // `await` is a unary operator and binds exactly as tightly.
            Expr::Unary { .. } | Expr::Await(_) => 13,
            Expr::Call { .. } | Expr::Member { .. } | Expr::Index { .. } => 16,
            Expr::Spread(_) => 1,
            // A literal printed as an operator expression binds like one, so
            // `(void 0).x` and `(-1).x` keep their parentheses.
            Expr::Undefined => 13,
            Expr::BigInt(d) if d.starts_with('-') => 13,
            _ => 17,
        }
    }

    /// Whether this is a literal with no side effects, so the minifier may
    /// drop or duplicate it.
    pub fn is_pure_literal(&self) -> bool {
        matches!(
            self,
            Expr::Num(_)
                | Expr::BigInt(_)
                | Expr::Str(_)
                | Expr::Bool(_)
                | Expr::Null
                | Expr::Undefined
                | Expr::Ident(_)
        )
    }

    /// Whether this may be written twice rather than bound to a name: a
    /// literal, an identifier, or a projection of one. Evaluating it a second
    /// time costs a load and observes nothing.
    pub fn is_duplicable(&self) -> bool {
        match self {
            // Every index the backend writes is a number or a loop counter.
            Expr::Member { obj, .. } | Expr::Index { obj, .. } => obj.is_duplicable(),
            _ => self.is_pure_literal(),
        }
    }

    /// Whether evaluating this can be skipped: no call and no assignment.
    /// Projections count as pure because the language has no null and
    /// no out-of-bounds index, so `x[0]` on a value the backend built cannot
    /// throw.
    pub fn is_pure(&self) -> bool {
        match self {
            Expr::Call { .. } | Expr::Assign { .. } => false,
            // Not for the call it usually wraps, but for the suspension
            // point: skipping one changes when the rest of the function runs.
            Expr::Await(_) => false,
            // A block-bodied arrow is a value, not the work inside it, but
            // treating one as pure invites hoisting it somewhere it would run
            // a different number of times. Only the value form is claimed.
            Expr::ArrowBlock { .. } => false,
            Expr::Arrow { .. } => true,
            Expr::Array(xs) | Expr::Seq(xs) => xs.iter().all(Expr::is_pure),
            Expr::Object(fs) => fs.iter().all(|(_, v)| v.is_pure()),
            Expr::Member { obj, .. } => obj.is_pure(),
            Expr::Index { obj, index } => obj.is_pure() && index.is_pure(),
            Expr::Unary { operand, .. } => operand.is_pure(),
            Expr::Binary { lhs, rhs, .. } => lhs.is_pure() && rhs.is_pure(),
            Expr::Cond { test, cons, alt } => test.is_pure() && cons.is_pure() && alt.is_pure(),
            Expr::Spread(x) => x.is_pure(),
            _ => true,
        }
    }

    /// Whether this certainly evaluates to a JavaScript boolean.
    ///
    /// Several rewrites below are sound only for booleans — `!!e` is `e` for a
    /// boolean and `Boolean(e)` for anything else, and `e && true` is `e` for a
    /// boolean and `true` for a truthy number. Every operand the backend gives
    /// these operators is a `Bool`, but the check is syntactic rather than
    /// trusting that, because the cost of being wrong is a silent miscompile.
    fn is_boolean(&self) -> bool {
        match self {
            Expr::Bool(_) => true,
            Expr::Unary { op: UnOp::Not, .. } => true,
            Expr::Binary { op, lhs, rhs } => match op {
                BinOp::StrictEq
                | BinOp::StrictNe
                | BinOp::Lt
                | BinOp::Le
                | BinOp::Gt
                | BinOp::Ge
                | BinOp::In => true,
                // `a && b` is `b` when `a` is truthy, so it is a boolean only
                // when both sides are.
                BinOp::And | BinOp::Or => lhs.is_boolean() && rhs.is_boolean(),
                _ => false,
            },
            Expr::Cond { cons, alt, .. } => cons.is_boolean() && alt.is_boolean(),
            _ => false,
        }
    }

    /// Structural equality, for the rewrites that need two occurrences of the
    /// same expression to be the same value. Only shapes that are cheap to
    /// compare and cannot hold a side effect answer `true`.
    pub(crate) fn same_as(&self, other: &Expr) -> bool {
        match (self, other) {
            (Expr::Ident(a), Expr::Ident(b)) => a == b,
            (Expr::Str(a), Expr::Str(b)) => a == b,
            (Expr::Bool(a), Expr::Bool(b)) => a == b,
            // By bits: `-0 == 0`, but they are different values.
            (Expr::Num(F64(a)), Expr::Num(F64(b))) => a.to_bits() == b.to_bits(),
            (Expr::BigInt(a), Expr::BigInt(b)) => a == b,
            (Expr::Null, Expr::Null) | (Expr::Undefined, Expr::Undefined) => true,
            (Expr::Member { obj: a, prop: p }, Expr::Member { obj: b, prop: q }) => {
                p == q && a.same_as(b)
            }
            (Expr::Index { obj: a, index: i }, Expr::Index { obj: b, index: j }) => {
                a.same_as(b) && i.same_as(j)
            }
            (Expr::Unary { op: x, operand: a }, Expr::Unary { op: y, operand: b }) => {
                x == y && a.same_as(b)
            }
            (
                Expr::Binary {
                    op: x,
                    lhs: a,
                    rhs: b,
                },
                Expr::Binary {
                    op: y,
                    lhs: c,
                    rhs: d,
                },
            ) => x == y && a.same_as(c) && b.same_as(d),
            _ => false,
        }
    }

    /// Rebuilds this node with each direct child passed through `r`, using
    /// the raw constructors. Children are visited in evaluation order.
    fn map_children<R: Rewrite + ?Sized>(self, r: &mut R) -> Expr {
        let mut go = |x: Box<Expr>| rewrite_boxed(x, |e| r.expr(e));
        match self {
            Expr::Array(xs) => Expr::Array(xs.into_iter().map(|x| r.expr(x)).collect()),
            Expr::Seq(xs) => Expr::Seq(xs.into_iter().map(|x| r.expr(x)).collect()),
            Expr::Object(fs) => Expr::Object(fs.into_iter().map(|(k, v)| (k, r.expr(v))).collect()),
            Expr::Member { obj, prop } => Expr::Member { obj: go(obj), prop },
            Expr::Index { obj, index } => {
                let obj = go(obj);
                Expr::Index {
                    obj,
                    index: go(index),
                }
            }
            Expr::Call { callee, args } => {
                let callee = rewrite_boxed(callee, |e| r.expr(e));
                Expr::Call {
                    callee,
                    args: args.into_iter().map(|a| r.expr(a)).collect(),
                }
            }
            Expr::Unary { op, operand } => Expr::Unary {
                op,
                operand: go(operand),
            },
            Expr::Binary { op, lhs, rhs } => {
                let lhs = go(lhs);
                Expr::Binary {
                    op,
                    lhs,
                    rhs: go(rhs),
                }
            }
            Expr::Cond { test, cons, alt } => {
                let test = go(test);
                let cons = go(cons);
                Expr::Cond {
                    test,
                    cons,
                    alt: go(alt),
                }
            }
            Expr::Assign { target, value } => {
                let target = go(target);
                Expr::Assign {
                    target,
                    value: go(value),
                }
            }
            Expr::Arrow {
                params,
                body,
                is_async,
            } => Expr::Arrow {
                params,
                body: go(body),
                is_async,
            },
            Expr::ArrowBlock {
                params,
                body,
                is_async,
            } => Expr::ArrowBlock {
                params,
                body: r.block(body),
                is_async,
            },
            Expr::Await(x) => Expr::Await(go(x)),
            Expr::Spread(x) => Expr::Spread(go(x)),
            leaf => leaf,
        }
    }

    /// Passes each direct child to `v`, in evaluation order.
    fn visit_children<'a, V: Visit<'a> + ?Sized>(&'a self, v: &mut V) {
        match self {
            Expr::Array(xs) | Expr::Seq(xs) => xs.iter().for_each(|x| v.expr(x)),
            Expr::Object(fs) => fs.iter().for_each(|(_, x)| v.expr(x)),
            Expr::Member { obj: x, .. }
            | Expr::Unary { operand: x, .. }
            | Expr::Arrow { body: x, .. }
            | Expr::Await(x)
            | Expr::Spread(x) => v.expr(x),
            Expr::Index { obj: a, index: b }
            | Expr::Binary { lhs: a, rhs: b, .. }
            | Expr::Assign {
                target: a,
                value: b,
            } => {
                v.expr(a);
                v.expr(b);
            }
            Expr::Call { callee, args } => {
                v.expr(callee);
                args.iter().for_each(|a| v.expr(a));
            }
            Expr::Cond { test, cons, alt } => {
                v.expr(test);
                v.expr(cons);
                v.expr(alt);
            }
            Expr::ArrowBlock { body, .. } => body.iter().for_each(|s| v.stmt(s)),
            _ => {}
        }
    }
}

impl Stmt {
    /// Rebuilds this statement with each direct child passed through `r`:
    /// expressions to [`Rewrite::expr`], nested bodies to [`Rewrite::block`].
    fn map_children<R: Rewrite + ?Sized>(self, r: &mut R) -> Stmt {
        match self {
            Stmt::Var { kind, name, init } => Stmt::Var {
                kind,
                name,
                init: init.map(|e| r.expr(e)),
            },
            Stmt::Func {
                name,
                params,
                body,
                is_async,
            } => Stmt::Func {
                name,
                params,
                body: r.block(body),
                is_async,
            },
            Stmt::Return(e) => Stmt::Return(e.map(|e| r.expr(e))),
            Stmt::If { cond, then, else_ } => {
                let cond = r.expr(cond);
                let then = r.block(then);
                Stmt::If {
                    cond,
                    then,
                    else_: r.block(else_),
                }
            }
            Stmt::While { cond, body } => {
                let cond = r.expr(cond);
                Stmt::While {
                    cond,
                    body: r.block(body),
                }
            }
            Stmt::Switch { disc, cases } => {
                let disc = r.expr(disc);
                let cases = cases
                    .into_iter()
                    .map(|(t, b)| {
                        let t = t.map(|t| r.expr(t));
                        (t, r.block(b))
                    })
                    .collect();
                Stmt::Switch { disc, cases }
            }
            Stmt::Expr(e) => Stmt::Expr(r.expr(e)),
            Stmt::Throw(e) => Stmt::Throw(r.expr(e)),
            Stmt::ExportDefault(e) => Stmt::ExportDefault(r.expr(e)),
            Stmt::Block(b) => Stmt::Block(r.block(b)),
            other @ (Stmt::Break | Stmt::Continue | Stmt::Raw(_) | Stmt::RawDecl { .. }) => other,
        }
    }

    /// Passes each direct child to `v`, in evaluation order.
    fn visit_children<'a, V: Visit<'a> + ?Sized>(&'a self, v: &mut V) {
        match self {
            Stmt::Var { init: e, .. } | Stmt::Return(e) => {
                if let Some(e) = e {
                    v.expr(e);
                }
            }
            Stmt::Func { body, .. } | Stmt::Block(body) => body.iter().for_each(|s| v.stmt(s)),
            Stmt::If { cond, then, else_ } => {
                v.expr(cond);
                then.iter().chain(else_).for_each(|s| v.stmt(s));
            }
            Stmt::While { cond, body } => {
                v.expr(cond);
                body.iter().for_each(|s| v.stmt(s));
            }
            Stmt::Switch { disc, cases } => {
                v.expr(disc);
                for (t, b) in cases {
                    if let Some(t) = t {
                        v.expr(t);
                    }
                    b.iter().for_each(|s| v.stmt(s));
                }
            }
            Stmt::Expr(e) | Stmt::Throw(e) | Stmt::ExportDefault(e) => v.expr(e),
            Stmt::Break | Stmt::Continue | Stmt::Raw(_) | Stmt::RawDecl { .. } => {}
        }
    }
}

/// `f` applied to the expression in a box, keeping the box. A rewrite moves
/// every node it passes through, and moving one out of its box and into a new
/// one was an allocation and a free per node per pass.
fn rewrite_boxed(mut b: Box<Expr>, f: impl FnOnce(Expr) -> Expr) -> Box<Expr> {
    let e = std::mem::replace(&mut *b, Expr::Null);
    *b = f(e);
    b
}

/// A rewrite of the tree. Each method's default rebuilds the node from its
/// rewritten children, so a pass overrides only the nodes it acts on.
trait Rewrite {
    fn expr(&mut self, e: Expr) -> Expr {
        e.map_children(self)
    }
    fn stmt(&mut self, s: Stmt) -> Stmt {
        s.map_children(self)
    }
    fn block(&mut self, body: Vec<Stmt>) -> Vec<Stmt> {
        body.into_iter().map(|s| self.stmt(s)).collect()
    }
}

/// A read-only walk of the tree. Each method's default visits the node's
/// children, so a pass overrides only the nodes it looks at.
trait Visit<'a> {
    fn expr(&mut self, e: &'a Expr) {
        e.visit_children(self);
    }
    fn stmt(&mut self, s: &'a Stmt) {
        s.visit_children(self);
    }
}

/// Reapplies the simplifying constructors to a node whose children were just
/// rebuilt, for the passes that fold as they go. The node's own boxes are
/// handed back to it whenever nothing simplifies, which is nearly always.
fn simplified(e: Expr) -> Expr {
    match e {
        Expr::Unary { op, operand } => simplify_un(op, operand),
        Expr::Binary { op, lhs, rhs } => simplify_bin(op, lhs, rhs),
        Expr::Cond { test, cons, alt } => simplify_cond(test, cons, alt),
        Expr::Await(x) => Expr::awaited(*x),
        Expr::Call { callee, args } => Expr::checked(callee, args),
        other => other,
    }
}

/// The runtime's range checks: `$ovI64(v)` answers `v`, or aborts with
/// `integer overflow` when `v` is outside an `I64`.
const RANGE_CHECKS: [(&str, Prim); 10] = [
    ("$ovI8", Prim::I8),
    ("$ovI16", Prim::I16),
    ("$ovI32", Prim::I32),
    ("$ovI64", Prim::I64),
    ("$ovI128", Prim::I128),
    ("$ovU8", Prim::U8),
    ("$ovU16", Prim::U16),
    ("$ovU32", Prim::U32),
    ("$ovU64", Prim::U64),
    ("$ovU128", Prim::U128),
];

impl Expr {
    /// `v` checked to be inside the integer `p`, or `v` itself when it is a
    /// literal that is. `at` is the place parameter naming where the operation
    /// was written, for the abort to name ([`Places`]).
    pub fn in_range(v: Expr, p: Prim, at: Option<String>) -> Expr {
        let name = RANGE_CHECKS
            .iter()
            .find(|c| c.1 == p)
            .map_or("$ovU128", |c| c.0);
        let mut args = vec![v];
        args.extend(at.map(Expr::Ident));
        Expr::checked(Box::new(Expr::ident(name)), args)
    }

    /// A call, or its first argument when the call is a range check that
    /// argument is a literal inside of.
    fn checked(callee: Box<Expr>, mut args: Vec<Expr>) -> Expr {
        // Taken out of the `Vec` in place: turning it into an array and back
        // allocated a new `Vec` for every one-argument call, every pass. A
        // value that fits drops the place after it along with the check.
        if let (Expr::Ident(name), [arg, ..]) = (&*callee, args.as_mut_slice()) {
            if name.starts_with("$ov") {
                let range = RANGE_CHECKS
                    .iter()
                    .find(|c| c.0 == name)
                    .and_then(|c| c.1.int_range());
                let value = match arg {
                    // A range check's argument is an integer, so a number
                    // literal there is a whole one.
                    Expr::Num(n) => Some(n.0 as i128),
                    Expr::BigInt(d) => d.parse::<i128>().ok(),
                    _ => None,
                };
                if range.zip(value).is_some_and(|((lo, hi), x)| {
                    x >= lo && u128::try_from(x).map_or(true, |u| u <= hi)
                }) {
                    return std::mem::replace(arg, Expr::Null);
                }
            }
        }
        Expr::Call { callee, args }
    }
}

/// An arrow whose body is a single `return e` is just `=> e`.
fn concise(e: Expr) -> Expr {
    match e {
        // Matched in place, so a body that stays a block keeps its `Vec`.
        Expr::ArrowBlock {
            params,
            mut body,
            is_async,
        } => match body.as_mut_slice() {
            [Stmt::Return(Some(x))] => Expr::Arrow {
                params,
                body: Box::new(std::mem::replace(x, Expr::Null)),
                is_async,
            },
            _ => Expr::ArrowBlock {
                params,
                body,
                is_async,
            },
        },
        other => other,
    }
}

// ---------------------------------------------------------------------------
// Peepholes
// ---------------------------------------------------------------------------
//
// These run at construction, so the backend never has to ask for them and the
// folder never has to duplicate them. Each rewrite is either unconditional in
// JavaScript or guarded by `is_boolean` / `is_pure`; nothing here relies on
// what the Buri type checker knows, because this layer cannot see it.

fn simplify_un(op: UnOp, operand: Box<Expr>) -> Expr {
    match (op, &*operand) {
        (UnOp::Not, Expr::Bool(b)) => return Expr::Bool(!b),
        (UnOp::Neg, Expr::Num(F64(n))) => return Expr::Num(F64(-n)),
        // Folded rather than printed: `-` in front of `-5n` is `--5n`, which
        // JavaScript reads as a decrement.
        (UnOp::Neg, Expr::BigInt(d)) => {
            return Expr::BigInt(match d.strip_prefix('-') {
                Some(rest) => rest.to_string(),
                None if d == "0" => d.clone(),
                None => format!("-{d}"),
            });
        }
        (UnOp::Not, Expr::Unary { op: UnOp::Not, operand: inner })
            // `!!e` is `e` only when `e` is already a boolean.
            if inner.is_boolean() =>
        {
            return (**inner).clone();
        }
        // Negating an equality flips the operator rather than wrapping it.
        // Relational operators are deliberately absent: `!(a < b)` is not
        // `a >= b` when either side is NaN.
        (UnOp::Not, Expr::Binary { op: BinOp::StrictEq, lhs, rhs }) => {
            return Expr::bin(BinOp::StrictNe, (**lhs).clone(), (**rhs).clone());
        }
        (UnOp::Not, Expr::Binary { op: BinOp::StrictNe, lhs, rhs }) => {
            return Expr::bin(BinOp::StrictEq, (**lhs).clone(), (**rhs).clone());
        }
        _ => {}
    }
    Expr::Unary { op, operand }
}

fn simplify_bin(op: BinOp, lhs: Box<Expr>, rhs: Box<Expr>) -> Expr {
    // Both operands known.
    if let (Expr::Num(F64(a)), Expr::Num(F64(b))) = (&*lhs, &*rhs) {
        let (a, b) = (*a, *b);
        match op {
            BinOp::Add => return Expr::Num(F64(a + b)),
            BinOp::Sub => return Expr::Num(F64(a - b)),
            BinOp::Mul => return Expr::Num(F64(a * b)),
            BinOp::Lt => return Expr::Bool(a < b),
            BinOp::Le => return Expr::Bool(a <= b),
            BinOp::Gt => return Expr::Bool(a > b),
            BinOp::Ge => return Expr::Bool(a >= b),
            BinOp::StrictEq => return Expr::Bool(a == b),
            BinOp::StrictNe => return Expr::Bool(a != b),
            // A zero divisor is left alone: `1/0` is `Infinity` in JavaScript
            // and an abort in Buri, so folding it would answer a question the
            // language says has no answer.
            BinOp::Div if b != 0.0 => return Expr::Num(F64(a / b)),
            BinOp::Rem if b != 0.0 => return Expr::Num(F64(a % b)),
            _ => {}
        }
    }
    // The same folds at a `BigInt`, where the arithmetic is exact rather than
    // rounded — so a fold that overflows the `i128` doing it is declined
    // instead of being wrong. `U128`'s upper half never parses, which is the
    // same refusal by another route.
    if let (Expr::BigInt(a), Expr::BigInt(b)) = (&*lhs, &*rhs) {
        if let (Ok(a), Ok(b)) = (a.parse::<i128>(), b.parse::<i128>()) {
            let folded = match op {
                BinOp::Add => a.checked_add(b),
                BinOp::Sub => a.checked_sub(b),
                BinOp::Mul => a.checked_mul(b),
                _ => None,
            };
            if let Some(v) = folded {
                return Expr::BigInt(v.to_string());
            }
            match op {
                BinOp::Lt => return Expr::Bool(a < b),
                BinOp::Le => return Expr::Bool(a <= b),
                BinOp::Gt => return Expr::Bool(a > b),
                BinOp::Ge => return Expr::Bool(a >= b),
                BinOp::StrictEq => return Expr::Bool(a == b),
                BinOp::StrictNe => return Expr::Bool(a != b),
                _ => {}
            }
        }
    }
    if let (Expr::Str(a), Expr::Str(b)) = (&*lhs, &*rhs) {
        match op {
            BinOp::Add => return Expr::Str(format!("{a}{b}")),
            BinOp::StrictEq => return Expr::Bool(a == b),
            BinOp::StrictNe => return Expr::Bool(a != b),
            _ => {}
        }
    }
    if let (Expr::Bool(a), Expr::Bool(b)) = (&*lhs, &*rhs) {
        match op {
            BinOp::StrictEq => return Expr::Bool(a == b),
            BinOp::StrictNe => return Expr::Bool(a != b),
            _ => {}
        }
    }
    // `undefined === undefined`, and two literals of different types, which
    // are never strictly equal. A `.None` inlined into a `.Some` test is this.
    if matches!(op, BinOp::StrictEq | BinOp::StrictNe) {
        if let Some(eq) = literals_strictly_equal(&lhs, &rhs) {
            return Expr::Bool(eq == (op == BinOp::StrictEq));
        }
    }

    match op {
        // Comparing a boolean against a literal is the boolean, or its
        // negation. This is what a pattern test on `true`/`false` produces.
        BinOp::StrictEq | BinOp::StrictNe => {
            let eq = op == BinOp::StrictEq;
            if let Expr::Bool(b) = *rhs {
                if lhs.is_boolean() {
                    return if b == eq {
                        *lhs
                    } else {
                        simplify_un(UnOp::Not, lhs)
                    };
                }
            }
            if let Expr::Bool(b) = *lhs {
                if rhs.is_boolean() {
                    return if b == eq {
                        *rhs
                    } else {
                        simplify_un(UnOp::Not, rhs)
                    };
                }
            }
        }
        BinOp::And => {
            match (&*lhs, &*rhs) {
                (Expr::Bool(true), _) => return *rhs,
                (Expr::Bool(false), _) => return Expr::Bool(false),
                // `e && true` is `e` only for a boolean `e`: `1 && true` is
                // `true`, not `1`.
                (_, Expr::Bool(true)) if lhs.is_boolean() => return *lhs,
                (_, Expr::Bool(false)) if lhs.is_pure() => return Expr::Bool(false),
                _ => {}
            }
            // `same_as` answers only for pure expressions, so dropping one
            // drops nothing.
            if lhs.same_as(&rhs) {
                return *lhs;
            }
            // A tag test cannot hold two different values at once. This is what
            // an or-pattern's alternatives collapse to once each has been
            // rewritten against the branch it sits under.
            if exclusive_equalities(&lhs, &rhs) {
                return Expr::Bool(false);
            }
        }
        BinOp::Or => {
            match (&*lhs, &*rhs) {
                (Expr::Bool(true), _) => return Expr::Bool(true),
                (Expr::Bool(false), _) => return *rhs,
                (_, Expr::Bool(false)) if lhs.is_boolean() => return *lhs,
                (_, Expr::Bool(true)) if lhs.is_pure() => return Expr::Bool(true),
                _ => {}
            }
            if lhs.same_as(&rhs) {
                return *lhs;
            }
        }
        _ => {}
    }

    Expr::Binary { op, lhs, rhs }
}

/// Whether two literals are `===`, where that holds whatever their values:
/// `None` unless both are literals and the answer needs no arithmetic.
fn literals_strictly_equal(lhs: &Expr, rhs: &Expr) -> Option<bool> {
    let kind = |e: &Expr| match e {
        Expr::Num(_) => Some(0),
        Expr::BigInt(_) => Some(1),
        Expr::Str(_) => Some(2),
        Expr::Bool(_) => Some(3),
        Expr::Null => Some(4),
        Expr::Undefined => Some(5),
        _ => None,
    };
    let (a, b) = (kind(lhs)?, kind(rhs)?);
    match (lhs, rhs) {
        _ if a != b => Some(false),
        (Expr::Null, Expr::Null) | (Expr::Undefined, Expr::Undefined) => Some(true),
        _ => None,
    }
}

/// Whether `x === a` and `x === b` cannot both hold: the same `x`, which
/// `same_as` only answers for pure ones, against two different constants.
fn exclusive_equalities(lhs: &Expr, rhs: &Expr) -> bool {
    let (
        Expr::Binary {
            op: BinOp::StrictEq,
            lhs: a,
            rhs: av,
        },
        Expr::Binary {
            op: BinOp::StrictEq,
            lhs: b,
            rhs: bv,
        },
    ) = (lhs, rhs)
    else {
        return false;
    };
    // Compared as `===` does, where `-0` is `0`. An identifier has no key:
    // `x === y && x === 1` holds when `y` is 1.
    a.same_as(b) && matches!((LiteralKey::of(av), LiteralKey::of(bv)), (Some(x), Some(y)) if x != y)
}

fn simplify_cond(mut test: Box<Expr>, cons: Box<Expr>, alt: Box<Expr>) -> Expr {
    match &*test {
        Expr::Bool(true) => return *cons,
        Expr::Bool(false) => return *alt,
        _ => {}
    }
    // `c ? true : false` is `c`, and `c ? false : true` is `!c`.
    if let (Expr::Bool(a), Expr::Bool(b)) = (&*cons, &*alt) {
        if *a && !*b && test.is_boolean() {
            return *test;
        }
        if !*a && *b {
            return simplify_un(UnOp::Not, test);
        }
    }
    // Both branches the same value, and nothing observable in choosing.
    if cons.same_as(&alt) && test.is_pure() {
        return *cons;
    }
    // A branch that yields a constant boolean is a short-circuit. Sound only
    // for a boolean test: `5 ? true : x` is `true`, where `5 || x` is `5`.
    if test.is_boolean() {
        match (&*cons, &*alt) {
            (Expr::Bool(true), _) => return simplify_bin(BinOp::Or, test, alt),
            (Expr::Bool(false), _) => {
                return simplify_bin(BinOp::And, Box::new(simplify_un(UnOp::Not, test)), alt)
            }
            (_, Expr::Bool(true)) => {
                return simplify_bin(BinOp::Or, Box::new(simplify_un(UnOp::Not, test)), cons)
            }
            (_, Expr::Bool(false)) => return simplify_bin(BinOp::And, test, cons),
            _ => {}
        }
    }
    // `!c ? a : b` is `c ? b : a`, which is one character shorter and reads
    // in the order the source did.
    if let Expr::Unary {
        op: UnOp::Not,
        operand,
    } = &mut *test
    {
        if operand.is_boolean() {
            let operand = std::mem::replace(operand, Box::new(Expr::Null));
            return simplify_cond(operand, alt, cons);
        }
    }
    // A ternary whose branches share an arm folds into a single test.
    // `c ? (p ? x : y) : y`  ->  `c && p ? x : y`
    if let Expr::Cond {
        test: p,
        cons: x,
        alt: y,
    } = &*cons
    {
        if y.same_as(&alt) && p.is_pure() {
            return simplify_cond(
                Box::new(Expr::bin(BinOp::And, *test, (**p).clone())),
                x.clone(),
                alt,
            );
        }
    }
    // `c ? x : (p ? x : y)`  ->  `c || p ? x : y`
    if let Expr::Cond {
        test: p,
        cons: x,
        alt: y,
    } = &*alt
    {
        if x.same_as(&cons) && p.is_pure() {
            return simplify_cond(
                Box::new(Expr::bin(BinOp::Or, *test, (**p).clone())),
                cons,
                y.clone(),
            );
        }
    }
    Expr::Cond { test, cons, alt }
}

// ---------------------------------------------------------------------------
// Printing
// ---------------------------------------------------------------------------

pub struct Printer {
    out: String,
    /// Pretty output keeps newlines and indentation; `buri build --debug`
    /// wants to be readable and `--release` wants to be small.
    pretty: bool,
    /// Release-only syntactic compression (`!0`/`!1`, grouped `const`/`let`,
    /// `;}`, braceless single-statement control flow, `switch` unwrapping).
    compact: bool,
    depth: usize,
    /// How many expressions enclose the one being printed, and the most so far.
    nesting: usize,
    deepest: usize,
}

pub fn print(stmts: &[Stmt], pretty: bool) -> String {
    print_measured(stmts, pretty, false).0
}

/// One expression, printed compactly: what [`print`] writes for it as a
/// statement, less the `;` (and the parentheses an object needs there).
pub fn print_expr(e: &Expr) -> String {
    let mut p = Printer {
        out: String::new(),
        pretty: false,
        compact: false,
        depth: 0,
        nesting: 0,
        deepest: 0,
    };
    p.expr(e, 0);
    p.out
}

/// The printed text, and how deep its expressions nest.
fn print_measured(stmts: &[Stmt], pretty: bool, compact: bool) -> (String, usize) {
    let mut p = Printer {
        out: String::new(),
        pretty,
        compact,
        depth: 0,
        nesting: 0,
        deepest: 0,
    };
    p.stmts(stmts);
    (p.out, p.deepest)
}

/// How deep a module's expressions may nest. V8's parser runs out of stack
/// between 1,500 and 2,000 nested calls, and a sum of 2,000 terms is 2,000
/// nested overflow checks.
const DEEPEST: usize = 500;

/// [`print`], for a module an engine loads. Where an expression nests deeper
/// than [`DEEPEST`], its statement's first-evaluated chain is cut into
/// `const`s declared before it, which an engine parses one at a time.
pub fn print_module(stmts: Vec<Stmt>, pretty: bool) -> String {
    let compact = !pretty;
    let (out, deepest) = print_measured(&stmts, pretty, compact);
    if deepest <= DEEPEST {
        return out;
    }
    // A name longer than every identifier the text holds is one nothing in
    // the program is called.
    let longest = raw_ident_runs(&out).map(|(_, i)| i.len()).max();
    let mut fresh = Fresh {
        prefix: "$".repeat(longest.unwrap_or_default() + 1),
        next: 0,
    };
    print_measured(&Unnest(&mut fresh).block(stmts), pretty, compact).0
}

/// Prints a module compactly with one `\n` between top-level statements:
/// keeps test bundles small while preserving unmangled names and
/// line-per-function stack frames.
pub fn print_module_lines(stmts: Vec<Stmt>) -> String {
    let render_lines = |stmts: &[Stmt]| -> (String, usize) {
        let mut p = Printer {
            out: String::new(),
            pretty: false,
            compact: false,
            depth: 0,
            nesting: 0,
            deepest: 0,
        };
        for (i, s) in stmts.iter().enumerate() {
            if i > 0 {
                p.out.push('\n');
            }
            p.stmt(s);
        }
        (p.out, p.deepest)
    };
    let (out, deepest) = render_lines(&stmts);
    if deepest <= DEEPEST {
        return out;
    }
    let longest = raw_ident_runs(&out).map(|(_, i)| i.len()).max();
    let mut fresh = Fresh {
        prefix: "$".repeat(longest.unwrap_or_default() + 1),
        next: 0,
    };
    render_lines(&Unnest(&mut fresh).block(stmts)).0
}

/// Names no part of the program uses: each starts with a run of `$` longer
/// than any name the program has.
struct Fresh {
    prefix: String,
    next: usize,
}

impl Fresh {
    fn name(&mut self) -> String {
        self.next += 1;
        format!("{}{}", self.prefix, self.next)
    }
}

/// Cuts each statement's first-evaluated chain, in every body, into `const`s
/// of at most [`DEEPEST`] links.
struct Unnest<'f>(&'f mut Fresh);

impl Rewrite for Unnest<'_> {
    fn block(&mut self, body: Vec<Stmt>) -> Vec<Stmt> {
        let mut out = Vec::with_capacity(body.len());
        for s in body {
            let mut s = self.stmt(s);
            // `while`'s condition runs again each time round, so it stays whole.
            if let Stmt::Var { init: Some(e), .. }
            | Stmt::Return(Some(e))
            | Stmt::Expr(e)
            | Stmt::Throw(e)
            | Stmt::ExportDefault(e)
            | Stmt::If { cond: e, .. }
            | Stmt::Switch { disc: e, .. } = &mut s
            {
                cut(e, &mut out, self.0);
            }
            out.push(s);
        }
        out
    }
}

/// Moves what `e`'s first-evaluated chain holds [`DEEPEST`] links down into
/// `const`s pushed to `out`, innermost first. Nothing in `e` runs before that
/// part does, so running it a statement earlier changes nothing.
fn cut(e: &mut Expr, out: &mut Vec<Stmt>, fresh: &mut Fresh) {
    let mut at = e;
    for _ in 0..DEEPEST {
        let Some(next) = first_evaluated(at) else {
            return;
        };
        at = next;
    }
    let name = fresh.name();
    let mut inner = std::mem::replace(at, Expr::Ident(name.clone()));
    cut(&mut inner, out, fresh);
    out.push(Stmt::Var {
        kind: VarKind::Const,
        name,
        init: Some(inner),
    });
}

/// The child `e` evaluates before anything else it does, if it always does.
fn first_evaluated(e: &mut Expr) -> Option<&mut Expr> {
    match e {
        Expr::Call { callee, args } if matches!(**callee, Expr::Ident(_)) => args.first_mut(),
        Expr::Binary { lhs: x, .. }
        | Expr::Unary { operand: x, .. }
        | Expr::Member { obj: x, .. }
        | Expr::Index { obj: x, .. }
        | Expr::Cond { test: x, .. }
        | Expr::Await(x) => Some(x),
        _ => None,
    }
}

impl Printer {
    fn nl(&mut self) {
        if self.pretty {
            self.out.push('\n');
            for _ in 0..self.depth {
                self.out.push_str("  ");
            }
        }
    }

    fn stmts(&mut self, stmts: &[Stmt]) {
        if !self.compact {
            for s in stmts {
                self.stmt(s);
            }
            return;
        }
        let mut i = 0usize;
        while let Some(s) = stmts.get(i) {
            if let Stmt::Var { kind, name, init } = s {
                self.nl();
                self.out.push_str(if *kind == VarKind::Const {
                    "const "
                } else {
                    "let "
                });
                self.out.push_str(name);
                if let Some(e) = init {
                    self.out.push('=');
                    self.expr(e, 1);
                }
                i = i.saturating_add(1);
                while let Some(Stmt::Var {
                    kind: next_kind,
                    name: next_name,
                    init: next_init,
                }) = stmts.get(i)
                {
                    if next_kind != kind {
                        break;
                    }
                    self.out.push(',');
                    self.out.push_str(next_name);
                    if let Some(e) = next_init {
                        self.out.push('=');
                        self.expr(e, 1);
                    }
                    i = i.saturating_add(1);
                }
                self.out.push(';');
            } else {
                self.stmt(s);
                i = i.saturating_add(1);
            }
        }
    }

    /// Prints statements inside `{ ... }`, eliding the trailing `;` before `}`
    /// in compact mode.
    fn stmts_block(&mut self, stmts: &[Stmt]) {
        self.stmts(stmts);
        if self.compact
            && self.out.ends_with(';')
            && !matches!(stmts.last(), Some(Stmt::Raw(_) | Stmt::RawDecl(_)))
        {
            self.out.pop();
        }
    }

    /// Prints `kw` followed by `e`, omitting the space when `e` begins with a
    /// punctuator (`(`, `[`, `{`, `!`, `-`, `+`, `~`, `'`, `"`).
    fn kw_expr(&mut self, kw: &str, e: &Expr, prec: u8) {
        self.out.push_str(kw);
        let space_pos = self.out.len();
        self.out.push(' ');
        self.expr(e, prec);
        if self.compact {
            if let Some(&first) = self.out.as_bytes().get(space_pos.saturating_add(1)) {
                if matches!(
                    first,
                    b'(' | b'[' | b'{' | b'!' | b'-' | b'+' | b'~' | b'\'' | b'"'
                ) {
                    self.out.remove(space_pos);
                }
            }
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Var { kind, name, init } => {
                self.nl();
                self.out.push_str(if *kind == VarKind::Const {
                    "const "
                } else {
                    "let "
                });
                self.out.push_str(name);
                if let Some(e) = init {
                    self.out.push('=');
                    self.expr(e, 1);
                }
                self.out.push(';');
            }
            Stmt::Func {
                name,
                params,
                body,
                is_async,
            } => {
                self.nl();
                if *is_async {
                    self.out.push_str("async ");
                }
                self.out.push_str("function ");
                self.out.push_str(name);
                self.out.push('(');
                self.out.push_str(&params.join(","));
                self.out.push_str("){");
                self.depth += 1;
                self.stmts_block(body);
                self.depth -= 1;
                self.nl();
                self.out.push('}');
            }
            Stmt::Return(e) => {
                self.nl();
                match e {
                    Some(e) => self.kw_expr("return", e, 0),
                    None => self.out.push_str("return"),
                }
                self.out.push(';');
            }
            Stmt::If { cond, then, else_ } => {
                self.nl();
                self.out.push_str("if(");
                self.expr(cond, 0);
                self.out.push(')');
                let braceless_then = self.compact
                    && matches!(then.as_slice(), [only] if can_omit_braces(only) && (else_.is_empty() || !ends_with_open_if(only)));
                if braceless_then {
                    if let [only] = then.as_slice() {
                        self.stmt(only);
                    }
                } else {
                    self.out.push('{');
                    self.depth += 1;
                    self.stmts_block(then);
                    self.depth -= 1;
                    self.nl();
                    self.out.push('}');
                }
                if !else_.is_empty() {
                    self.out.push_str("else");
                    // `else if` chains stay flat rather than nesting braces.
                    if let [only @ Stmt::If { .. }] = else_.as_slice() {
                        self.out.push(' ');
                        let saved = std::mem::take(&mut self.out);
                        self.stmt(only);
                        let inner = std::mem::replace(&mut self.out, saved);
                        self.out.push_str(inner.trim_start());
                    } else if self.compact
                        && matches!(else_.as_slice(), [only] if can_omit_braces(only))
                    {
                        if let [only] = else_.as_slice() {
                            let space_pos = self.out.len();
                            self.out.push(' ');
                            self.stmt(only);
                            if let Some(&first) =
                                self.out.as_bytes().get(space_pos.saturating_add(1))
                            {
                                if matches!(first, b'(' | b'[' | b'{') {
                                    self.out.remove(space_pos);
                                }
                            }
                        }
                    } else {
                        self.out.push('{');
                        self.depth += 1;
                        self.stmts_block(else_);
                        self.depth -= 1;
                        self.nl();
                        self.out.push('}');
                    }
                }
            }
            Stmt::While { cond, body } => {
                self.nl();
                self.out.push_str("while(");
                self.expr(cond, 0);
                self.out.push(')');
                if self.compact && matches!(body.as_slice(), [only] if can_omit_braces(only)) {
                    if let [only] = body.as_slice() {
                        self.stmt(only);
                    }
                } else {
                    self.out.push('{');
                    self.depth += 1;
                    self.stmts_block(body);
                    self.depth -= 1;
                    self.nl();
                    self.out.push('}');
                }
            }
            Stmt::Switch { disc, cases } => {
                self.nl();
                self.out.push_str("switch(");
                self.expr(disc, 0);
                self.out.push_str("){");
                self.depth += 1;
                let last_idx = cases.len().saturating_sub(1);
                for (ci, (test, body)) in cases.iter().enumerate() {
                    self.nl();
                    match test {
                        Some(t) => {
                            self.kw_expr("case", t, 0);
                            self.out.push(':');
                        }
                        None => self.out.push_str("default:"),
                    }
                    self.depth += 1;
                    let mut slice: &[Stmt] = body.as_slice();
                    if self.compact {
                        if let [Stmt::Block(inner)] = slice {
                            if !inner.iter().any(|st| matches!(st, Stmt::Var { .. })) {
                                slice = inner.as_slice();
                            }
                        }
                        if ci == last_idx && matches!(slice.last(), Some(Stmt::Break)) {
                            slice = slice
                                .get(..slice.len().saturating_sub(1))
                                .unwrap_or_default();
                        }
                    }
                    if let [Stmt::Block(inner), rest @ ..] = slice {
                        self.out.push('{');
                        self.stmts_block(inner);
                        self.depth -= 1;
                        self.nl();
                        self.out.push('}');
                        if !rest.is_empty() {
                            self.depth += 1;
                            self.stmts(rest);
                            self.depth -= 1;
                        }
                    } else {
                        self.stmts(slice);
                        self.depth -= 1;
                    }
                }
                if self.compact && self.out.ends_with(';') {
                    self.out.pop();
                }
                self.depth -= 1;
                self.nl();
                self.out.push('}');
            }
            Stmt::Expr(e) => {
                self.nl();
                // A statement may not begin with `{` or `function`.
                let needs_paren = matches!(e, Expr::Object(_) | Expr::ArrowBlock { .. });
                if needs_paren {
                    self.out.push('(');
                }
                self.expr(e, 0);
                if needs_paren {
                    self.out.push(')');
                }
                self.out.push(';');
            }
            Stmt::Throw(e) => {
                self.nl();
                self.kw_expr("throw", e, 0);
                self.out.push(';');
            }
            Stmt::Break => {
                self.nl();
                self.out.push_str("break;");
            }
            Stmt::Continue => {
                self.nl();
                self.out.push_str("continue;");
            }
            Stmt::Block(body) => {
                self.nl();
                self.out.push('{');
                self.depth += 1;
                self.stmts_block(body);
                self.depth -= 1;
                self.nl();
                self.out.push('}');
            }
            Stmt::ExportDefault(e) => {
                self.nl();
                self.out.push_str("export default ");
                self.expr(e, 0);
                self.out.push(';');
            }
            Stmt::Raw(s) => {
                self.nl();
                self.out.push_str(s);
            }
            Stmt::RawDecl(decl) => {
                self.nl();
                self.out.push_str(decl.src);
            }
        }
    }

    fn expr(&mut self, e: &Expr, parent_prec: u8) {
        self.nesting += 1;
        self.deepest = self.deepest.max(self.nesting);
        self.expr_unmeasured(e, parent_prec);
        self.nesting -= 1;
    }

    fn expr_unmeasured(&mut self, e: &Expr, parent_prec: u8) {
        // A number is spelled once, for its binding and its text.
        // In compact mode, `!0` / `!1` is a unary expression (precedence 13).
        let (prec, number_text) = match e {
            Expr::Num(F64(n)) => {
                let text = number(*n);
                (number_prec(*n, &text), text)
            }
            Expr::Bool(_) if self.compact => (13, String::new()),
            _ => (e.prec(), String::new()),
        };
        let paren = prec < parent_prec;
        if paren {
            self.out.push('(');
        }
        match e {
            Expr::Num(_) => self.out.push_str(&number_text),
            Expr::BigInt(s) => {
                self.out.push_str(s);
                self.out.push('n');
            }
            Expr::Str(s) => quote(&mut self.out, s),
            Expr::Bool(b) => self.out.push_str(if self.compact {
                if *b {
                    "!0"
                } else {
                    "!1"
                }
            } else if *b {
                "true"
            } else {
                "false"
            }),
            Expr::Null => self.out.push_str("null"),
            Expr::Undefined => self.out.push_str("void 0"),
            Expr::Ident(name) => self.out.push_str(name),
            Expr::Array(items) => {
                self.out.push('[');
                for (i, x) in items.iter().enumerate() {
                    if i > 0 {
                        self.out.push(',');
                    }
                    self.expr(x, 1);
                }
                self.out.push(']');
            }
            Expr::Object(fields) => {
                self.out.push('{');
                for (i, (k, v)) in fields.iter().enumerate() {
                    if i > 0 {
                        self.out.push(',');
                    }
                    // Every key is an identifier: a field of a crossing record,
                    // an entry's name, or a name a chunk borrows.
                    self.out.push_str(k);
                    self.out.push(':');
                    self.expr(v, 1);
                }
                self.out.push('}');
            }
            Expr::Member { obj, prop } => {
                self.expr(obj, 16);
                self.out.push('.');
                self.out.push_str(prop);
            }
            Expr::Index { obj, index } => {
                self.expr(obj, 16);
                self.out.push('[');
                self.expr(index, 0);
                self.out.push(']');
            }
            Expr::Call { callee, args } => {
                self.expr(callee, 16);
                self.out.push('(');
                for (i, a) in args.iter().enumerate() {
                    if i > 0 {
                        self.out.push(',');
                    }
                    self.expr(a, 1);
                }
                self.out.push(')');
            }
            Expr::Unary { op, operand } => {
                self.out.push_str(op.text());
                // `- -x` must not print as `--x`.
                if matches!(op, UnOp::Neg) && starts_with_sign(operand) {
                    self.out.push(' ');
                }
                self.expr(operand, 13);
            }
            Expr::Binary { op, lhs, rhs } => {
                let p = op.prec();
                self.expr(lhs, p);
                self.out.push_str(op.text());
                // `a - -b` and `a + +b` need the space back — `starts_with_sign`
                // says which right operands begin with one, and a negative
                // `BigInt` literal is one of them: `0n - -1n` printed as
                // `0n--1n` is the decrement operator and does not parse.
                let needs_space = matches!(op, BinOp::Sub | BinOp::Add) && starts_with_sign(rhs);
                if needs_space {
                    self.out.push(' ');
                }
                // Left-associative, so the right operand binds one tighter,
                // except for strictly associative bitwise/logical ops.
                let rhs_prec = if self.compact
                    && matches!(
                        op,
                        BinOp::And | BinOp::Or | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor
                    ) {
                    p
                } else {
                    p + 1
                };
                self.expr(rhs, rhs_prec);
            }
            Expr::Await(e) => {
                self.out.push_str("await ");
                self.expr(e, 13);
            }
            Expr::Cond { test, cons, alt } => {
                self.expr(test, 3);
                self.out.push('?');
                self.expr(cons, 1);
                self.out.push(':');
                self.expr(alt, 1);
            }
            Expr::Assign { target, value } => {
                self.expr(target, 16);
                self.out.push('=');
                self.expr(value, 1);
            }
            Expr::Arrow {
                params,
                body,
                is_async,
            } => {
                if *is_async {
                    if self.compact && params.len() != 1 {
                        self.out.push_str("async");
                    } else {
                        self.out.push_str("async ");
                    }
                }
                self.arrow_params(params);
                self.out.push_str("=>");
                // An arrow body that is an object literal needs parentheses.
                if matches!(&**body, Expr::Object(_)) {
                    self.out.push('(');
                    self.expr(body, 0);
                    self.out.push(')');
                } else {
                    self.expr(body, 1);
                }
            }
            Expr::ArrowBlock {
                params,
                body,
                is_async,
            } => {
                if *is_async {
                    if self.compact && params.len() != 1 {
                        self.out.push_str("async");
                    } else {
                        self.out.push_str("async ");
                    }
                }
                self.arrow_params(params);
                self.out.push_str("=>{");
                self.depth += 1;
                self.stmts_block(body);
                self.depth -= 1;
                self.nl();
                self.out.push('}');
            }
            Expr::Seq(items) => {
                for (i, x) in items.iter().enumerate() {
                    if i > 0 {
                        self.out.push(',');
                    }
                    self.expr(x, 1);
                }
            }
            Expr::Spread(inner) => {
                self.out.push_str("...");
                self.expr(inner, 1);
            }
        }
        if paren {
            self.out.push(')');
        }
    }

    fn arrow_params(&mut self, params: &[String]) {
        if let [only] = params {
            self.out.push_str(only);
        } else {
            self.out.push('(');
            self.out.push_str(&params.join(","));
            self.out.push(')');
        }
    }
}

/// Whether `s` is legal as the braceless single-statement body of `if`/`else`/`while`.
fn can_omit_braces(s: &Stmt) -> bool {
    !matches!(
        s,
        Stmt::Var { .. } | Stmt::Func { .. } | Stmt::Raw(_) | Stmt::RawDecl(_) | Stmt::Block(_)
    )
}

/// Whether `s`, when printed without braces as the `then` branch of an `if`
/// that has an `else`, would leave a dangling `if` that captures the `else`.
fn ends_with_open_if(s: &Stmt) -> bool {
    match s {
        Stmt::If { else_, .. } => {
            if else_.is_empty() {
                true
            } else if let [only] = else_.as_slice() {
                can_omit_braces(only) && ends_with_open_if(only)
            } else {
                false
            }
        }
        Stmt::While { body, .. } => {
            matches!(body.as_slice(), [only] if can_omit_braces(only) && ends_with_open_if(only))
        }
        _ => false,
    }
}

fn starts_with_sign(e: &Expr) -> bool {
    match e {
        // `-0` too: `a - -0` printed as `a--0` is a decrement.
        Expr::Num(F64(n)) => n.is_sign_negative() && !n.is_nan(),
        Expr::BigInt(s) => s.starts_with('-'),
        Expr::Unary { op: UnOp::Neg, .. } => true,
        _ => false,
    }
}

/// The shortest spelling of a number that round-trips.
pub fn number(n: f64) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n.is_infinite() {
        return if n > 0.0 { "1/0".into() } else { "-1/0".into() };
    }
    if n == 0.0 && n.is_sign_negative() {
        return "-0".into();
    }
    // Most literals are whole numbers, spelled by their digits, which costs
    // far less than the shortest-float search below. One ending in no zero is
    // never shorter as an exponent, which spells every digit and more.
    if n.fract() == 0.0 && n.abs() < 1e15 {
        let mut s = String::new();
        push_int(&mut s, n as i64);
        if !s.ends_with('0') {
            return s;
        }
    }
    let mut s = format!("{n}");
    // Shorten `0.5` to `.5`.
    if let Some(rest) = s.strip_prefix("0.") {
        s = format!(".{rest}");
    } else if let Some(rest) = s.strip_prefix("-0.") {
        s = format!("-.{rest}");
    }
    // Exponent form when it is shorter, which it is for anything with a long
    // run of zeroes on either side of the point. Both forms are Rust's
    // shortest spelling that reads back as `n`.
    let exp = format!("{n:e}");
    if exp.len() < s.len() {
        s = exp;
    }
    s
}

/// How tightly a number binds, printed as `text` ([`number`]): a literal
/// printed as an operator expression binds like one, so `(-1).x` keeps its
/// parentheses.
fn number_prec(n: f64, text: &str) -> u8 {
    if n.is_infinite() {
        BinOp::Div.prec()
    } else if n.is_sign_negative() && !n.is_nan() {
        13
    } else if !n.is_nan() && !text.contains(['.', 'e']) {
        // `1.x` reads as a malformed number, where `(1).x` is a property.
        15
    } else {
        17
    }
}

/// Appends `n` in decimal, as `to_string` spells it, without the formatter.
pub(crate) fn push_int(out: &mut String, n: i64) {
    if n < 0 {
        out.push('-');
    }
    let mut m = n.unsigned_abs();
    let mut digits = [0u8; 20];
    let mut at = digits.len();
    for d in digits.iter_mut().rev() {
        *d = b'0' + (m % 10) as u8;
        at -= 1;
        m /= 10;
        if m == 0 {
            break;
        }
    }
    let s = digits
        .get(at..)
        .and_then(|d| std::str::from_utf8(d).ok())
        .unwrap_or_default();
    out.push_str(s);
}

/// Appends `s` as a string literal to `out`.
pub fn quote(out: &mut String, s: &str) {
    // Most strings need no escape at all: printable ASCII, with no
    // backslash or quote.
    if s.bytes()
        .all(|b| (0x20..0x7f).contains(&b) && !matches!(b, b'\\' | b'\'' | b'"'))
    {
        out.push('\'');
        out.push_str(s);
        out.push('\'');
        return;
    }
    // Pick whichever quote needs less escaping.
    let singles = s.matches('\'').count();
    let doubles = s.matches('"').count();
    let q = if singles <= doubles { '\'' } else { '"' };
    out.push(q);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            '\0' => out.push_str("\\0"),
            c if c == q => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push(q);
}

// ---------------------------------------------------------------------------
// Minification
// ---------------------------------------------------------------------------

/// Runs the optimisation passes over a whole program.
///
/// `mangle` is the one thing a caller varies: a debug build keeps its names,
/// because a name is what makes a stack trace useful. Folding and
/// dead-code elimination are not optional — a program that ran them only
/// sometimes would be two programs. `places` names where each check was
/// written; [`merge_identical`] looks past them.
pub fn minify(stmts: Vec<Stmt>, roots: &[String], mangle: bool, places: &Places) -> Vec<Stmt> {
    minify_live(eliminate_dead(stmts, roots), roots, mangle, places, None)
}

/// [`minify`] over statements [`eliminate_dead`] has been over. `hashes`, when
/// given, is a hash of each function's parameters, body and `async`, by
/// position, which the caller already took: [`merge_identical`] then walks
/// no body to take its own.
pub fn minify_live(
    stmts: Vec<Stmt>,
    roots: &[String],
    mangle: bool,
    places: &Places,
    hashes: Option<&[u64]>,
) -> Vec<Stmt> {
    // Folding is most of the work here, and most of the functions a program
    // declares never need it: about six in ten in a large web build are
    // unreachable, or the same body as one declared before them. Two bodies
    // that are the same before folding are the same after it, and folding
    // removes references rather than adding them, so dropping those first
    // leaves the same program for the passes below.
    let mut stmts = merge_identical(stmts, roots, places, hashes);
    crate::profile::work(
        crate::profile::Work::JsFunctionsFolded,
        stmts
            .iter()
            .filter(|s| matches!(s, Stmt::Func { .. }))
            .count(),
    );
    {
        // Sharing a constant aggregate hides its contents from the folder:
        // `[3, 'x'][0]` is `3`, but `$k0[0]` is an array read. The table lets
        // the folder see through the declaration; whichever declarations
        // nothing needs afterwards are dropped below.
        let table = constant_table(&stmts);
        // Folding turns branches into expressions, which leaves temporaries
        // nothing reads; cleanup removes them, which exposes more folding —
        // and cleanup is also what turns `const x = $k0; x[0]` into `$k0[0]`,
        // so reading through has to happen inside that loop rather than
        // before it. The three run together, per body, until none of them has
        // anything left to do.
        //
        // Each top-level statement is its own job: nothing here looks across
        // two of them, so they run on the crate's workers and come back in
        // order.
        //
        // The top level is declarations and expressions, never a branch, so
        // folding leaves nothing there to flatten. A function's body is
        // folded by its first round of cleanup, not here as well.
        let rounds = if mangle {
            RELEASE_CLEANUP_ROUNDS
        } else {
            CLEANUP_ROUNDS
        };
        stmts = each_statement(stmts, |s| match s {
            Stmt::Func {
                name,
                params,
                body,
                is_async,
            } => clean_function(name, params, body, is_async, &table, rounds),
            other => Fold(&HashMap::default()).stmt(other),
        });
        // Last, so that two instances which only became the same through
        // folding and inlining are still seen as the same. Release runs
        // multi-pass alpha-equivalence and 2-node SCC merging; Debug stays
        // fast with a single exact pass.
        stmts = if mangle {
            merge_identical_deep(stmts, roots, places)
        } else {
            merge_identical(stmts, roots, places, None)
        };
    }
    stmts = eliminate_dead(stmts, roots);
    lower_places(&mut stmts, places);
    if mangle {
        stmts = mangle_program(stmts, roots);
    }
    stmts
}

/// Whether a program with this many functions is worth the crate's workers.
///
/// Starting them costs a few hundred microseconds a call. The hundreds of
/// runtime declarations a program carries are no work at all, so it is the
/// functions that are counted, and a program the size of the prelude floor
/// stays on one thread.
pub(crate) fn worth_workers(functions: usize) -> bool {
    functions >= 64
}

/// `f` over each statement, on the crate's workers, with the results in the
/// order the statements came in.
fn each_statement<F>(stmts: Vec<Stmt>, f: F) -> Vec<Stmt>
where
    F: Fn(Stmt) -> Stmt + Sync,
{
    each_statement_with(stmts, || (), |(), s| f(s))
}

/// The same, where each worker keeps a scratch table of its own — under the
/// contract `parallel::map_with` states.
fn each_statement_with<S, I, F>(stmts: Vec<Stmt>, init: I, f: F) -> Vec<Stmt>
where
    I: Fn() -> S + Sync,
    F: Fn(&mut S, Stmt) -> Stmt + Sync,
{
    if !worth_workers(
        stmts
            .iter()
            .filter(|s| matches!(s, Stmt::Func { .. }))
            .count(),
    ) {
        let mut state = init();
        return stmts.into_iter().map(|s| f(&mut state, s)).collect();
    }
    // One queue the workers take statements from, each with its place, until
    // it runs dry. A statement is far more work than taking the lock. One job
    // per statement keeps as many workers as before: each worker's first job
    // empties the queue, and the rest find it empty.
    let jobs = stmts.len();
    let queue = std::sync::Mutex::new(stmts.into_iter().enumerate());
    let next = || {
        queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .next()
    };
    let mut done: Vec<(usize, Stmt)> = crate::parallel::map_with(jobs, init, |state, _| {
        std::iter::from_fn(&next)
            .map(|(i, s)| (i, f(state, s)))
            .collect::<Vec<_>>()
    })
    .into_iter()
    .flatten()
    .collect();
    done.sort_unstable_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, s)| s).collect()
}

// -- constant folding --------------------------------------------------------

/// Whether a `continue` in these statements targets *this* loop.
///
/// A `continue` inside a nested loop belongs to that loop, and one inside a
/// nested function or closure is not a `continue` at all, so neither is
/// descended into.
fn reaches_continue(body: &[Stmt]) -> bool {
    body.iter().any(|s| match s {
        Stmt::Continue => true,
        Stmt::If { then, else_, .. } => reaches_continue(then) || reaches_continue(else_),
        Stmt::Switch { cases, .. } => cases.iter().any(|(_, b)| reaches_continue(b)),
        Stmt::Block(b) => reaches_continue(b),
        _ => false,
    })
}

/// Whether a `break` in these statements targets *this* loop.
///
/// A `break` is not merely a loop exit: inside a `switch` it ends the case, and
/// the same `break` in a body that stopped being a loop would mean something
/// else. Rather than reason about which, the loop is only unwrapped when there
/// is no `break` to reason about — which is the case for every arm that
/// `return`s, and that is the shape this exists for.
fn reaches_break(body: &[Stmt]) -> bool {
    body.iter().any(|s| match s {
        Stmt::Break => true,
        Stmt::If { then, else_, .. } => reaches_break(then) || reaches_break(else_),
        Stmt::Block(b) => reaches_break(b),
        // A `break` inside a nested `switch` or loop belongs to that one.
        _ => false,
    })
}

/// Whether every path through these statements leaves — which is what makes a
/// `while (true)` with no `break` and no `continue` run exactly once rather
/// than forever.
fn always_exits(body: &[Stmt]) -> bool {
    match body.last() {
        Some(Stmt::Return(_) | Stmt::Throw(_)) => true,
        Some(Stmt::Block(b)) => always_exits(b),
        // A missing `else` is an empty one, which leaves on no path.
        Some(Stmt::If { then, else_, .. }) => always_exits(then) && always_exits(else_),
        _ => false,
    }
}

/// Constant folding, which also reads known slots of the shared constants in
/// `.0` through (see [`constant_table`]). Reading through as part of the fold
/// rather than as a pass before it saves rebuilding every body once more per
/// round of [`clean_function`].
struct Fold<'a>(&'a HashMap<String, Vec<Expr>>);

impl Fold<'_> {
    /// [`Rewrite::block`] over a body whose statements were folded already,
    /// but for those `touched` marks.
    fn touched(&mut self, body: Vec<Stmt>, touched: &[bool]) -> Vec<Stmt> {
        let mut out = Vec::with_capacity(body.len());
        for (s, &t) in body.into_iter().zip(touched) {
            let s = if t { self.stmt(s) } else { s };
            if Fold::push(&mut out, s) {
                break;
            }
        }
        out
    }

    /// Appends one folded statement to a block. Answers `true` when nothing
    /// after it can run, so the caller stops.
    fn push(out: &mut Vec<Stmt>, s: Stmt) -> bool {
        // Flatten the empty and singleton blocks folding produces. An empty one
        // adds nothing, and what was last stays last.
        match s {
            Stmt::Block(inner) if !inner.iter().any(is_declaration) => out.extend(inner),
            other => out.push(other),
        }
        // Nothing after `return`, `throw`, `break` or `continue` runs.
        matches!(
            out.last(),
            Some(Stmt::Return(_) | Stmt::Throw(_) | Stmt::Break | Stmt::Continue)
        )
    }
}

impl Rewrite for Fold<'_> {
    fn stmt(&mut self, s: Stmt) -> Stmt {
        match s.map_children(self) {
            Stmt::If {
                cond,
                mut then,
                mut else_,
            } => {
                // A branch whose condition is a known constant is not emitted.
                match &cond {
                    Expr::Bool(true) => return Stmt::Block(then),
                    // With no `else`, an empty block, which `push` drops.
                    Expr::Bool(false) => return Stmt::Block(else_),
                    _ => {}
                }
                // Two branches that differ only in a value are one expression.
                // Because this pass runs bottom-up, a chain collapses from the
                // inside out: the innermost `if`/`else` becomes a ternary, which
                // makes its parent's branch a single `return`, and so on.
                // Moved rather than cloned: `else_` holds the rest of the chain.
                // Matched in place, so branches that stay keep their `Vec`s.
                let take = |e: &mut Expr| std::mem::replace(e, Expr::Null);
                match (then.as_mut_slice(), else_.as_mut_slice()) {
                    ([Stmt::Return(Some(a))], [Stmt::Return(Some(b))]) => {
                        Stmt::Return(Some(Expr::cond(cond, take(a), take(b))))
                    }
                    (
                        [Stmt::Expr(Expr::Assign { target, value: a })],
                        [Stmt::Expr(Expr::Assign {
                            target: tb,
                            value: b,
                        })],
                    ) if target.same_as(tb) => Stmt::Expr(Expr::Assign {
                        target: Box::new(take(target)),
                        value: Box::new(Expr::cond(cond, take(a), take(b))),
                    }),
                    _ => Stmt::If { cond, then, else_ },
                }
            }
            Stmt::While { cond, body } => {
                // A `while(true)` that nothing jumps back to the top of and
                // nothing jumps out of, and that leaves on every path, runs
                // exactly once and is only a wrapper. Removing it is what lets
                // `block`'s truncation-after-a-terminator and the one-`return`
                // rule above reach what is inside — a tail-call loop whose only
                // `continue` sat in a branch folding just removed, say.
                //
                // A guarded match is not one of these. In tail position it is
                // a block and never a loop, because a tail call's `continue`
                // in one of its arms has to reach the function's loop
                // (`generate::match_stmts`, buri-lang/buri#249). Producing a
                // value, it is a loop that `break`s out with its answer, where
                // the `break` is doing real work and removing the loop around
                // it would run the arms after it as well. A tail-call loop and
                // a merged dispatch group both `continue`. All three are left
                // exactly as they were.
                if matches!(cond, Expr::Bool(true))
                    && !reaches_continue(&body)
                    && !reaches_break(&body)
                    && always_exits(&body)
                {
                    return Stmt::Block(self.block(body));
                }
                Stmt::While { cond, body }
            }
            other => other,
        }
    }

    fn block(&mut self, body: Vec<Stmt>) -> Vec<Stmt> {
        let mut out = Vec::with_capacity(body.len());
        for s in body {
            let s = self.stmt(s);
            if Fold::push(&mut out, s) {
                break;
            }
        }
        // Collapse trailing `if (c) { return a; } return b;` chains into
        // `return c ? a : b;`.
        while out.len() >= 2 {
            let collapsible = matches!(
                (out.get(out.len().saturating_sub(2)), out.last()),
                (
                    Some(Stmt::If {
                        then,
                        else_,
                        ..
                    }),
                    Some(Stmt::Return(Some(_)))
                ) if else_.is_empty() && matches!(then.as_slice(), [Stmt::Return(Some(_))])
            );
            if !collapsible {
                break;
            }
            let Some(Stmt::Return(Some(alt))) = out.pop() else {
                break;
            };
            let Some(Stmt::If { cond, mut then, .. }) = out.pop() else {
                break;
            };
            let Some(Stmt::Return(Some(cons))) = then.pop() else {
                break;
            };
            out.push(Stmt::Return(Some(Expr::cond(cond, cons, alt))));
        }
        out
    }

    fn expr(&mut self, e: Expr) -> Expr {
        if let Some(item) = read_through(self.0, &e) {
            return item;
        }
        // The simplifications themselves live in the smart constructors, so
        // that the backend gets them at construction and this pass gets them
        // again once its operands have folded.
        match simplified(e.map_children(self)) {
            Expr::Call { callee, mut args } => {
                // `Math.trunc` of something already known. Integer division emits
                // one of these, so this is what finishes folding `18 / 3`.
                if let [Expr::Num(F64(n))] = &args[..] {
                    if callee.same_as(&Expr::member(Expr::ident("Math"), "trunc")) {
                        return Expr::Num(F64(n.trunc()));
                    }
                }
                // `$str_format(c, t)` is the identity `t` whenever `c` is pure.
                if args.len() == 2
                    && matches!(callee.as_ref(), Expr::Ident(name) if name == "$str_format")
                    && args.first().is_some_and(Expr::is_pure)
                {
                    if let Some(t) = args.pop() {
                        return t;
                    }
                }
                Expr::Call { callee, args }
            }
            Expr::Index { obj, index } => {
                // Reading a known slot out of a value built right here. Structs,
                // tuples and enum payloads are all arrays, so this is what an
                // inlined accessor leaves behind once its argument has been moved
                // to where it is read.
                // Every literal index the backend writes is a slot position.
                if let (Expr::Array(items), Expr::Num(F64(i))) = (&*obj, &*index) {
                    let n = *i as usize;
                    if let Some(item) = items.get(n) {
                        // Only a scalar comes out. Lifting an aggregate out of a
                        // literal replaces one read of an array that was being
                        // built anyway with a *fresh* array at every occurrence —
                        // `ctx[1]` became `[]`, allocating on every call to
                        // something that ignores the argument.
                        if item.is_pure_literal()
                            && items.iter().enumerate().all(|(k, x)| k == n || x.is_pure())
                        {
                            return item.clone();
                        }
                    }
                }
                Expr::Index { obj, index }
            }
            other => concise(other),
        }
    }
}

fn is_declaration(s: &Stmt) -> bool {
    matches!(
        s,
        Stmt::Var { .. } | Stmt::Func { .. } | Stmt::RawDecl { .. }
    )
}

// -- shared constants --------------------------------------------------------

/// Replaces a known slot of a shared constant with the value in it.
///
/// The backend shares constant aggregates so that writing `Shape.Empty` in a
/// loop does not allocate an array per iteration. That is a win at run time
/// and a loss at compile time: the folder can turn `[3, 'x'][0]` into `3` and
/// can do nothing with `$k0[0]`. This puts the contents back within reach,
/// leaving the sharing in place for the reads that are still reads.
fn constant_table(stmts: &[Stmt]) -> HashMap<String, Vec<Expr>> {
    let mut table: HashMap<String, Vec<Expr>> = HashMap::default();
    for s in stmts {
        if let Stmt::Var {
            kind: VarKind::Const,
            name,
            init: Some(Expr::Array(items)),
        } = s
        {
            if name.starts_with("$k") {
                table.insert(name.clone(), items.clone());
            }
        }
    }
    table
}

/// What `e` reads, when it is `$k0[2]` and slot 2 of `$k0` holds something
/// free to copy. [`Fold`] asks this of every node before its children, and
/// runs over function bodies only, so it never meets the declarations.
fn read_through(table: &HashMap<String, Vec<Expr>>, e: &Expr) -> Option<Expr> {
    let Expr::Index { obj, index } = e else {
        return None;
    };
    let (Expr::Ident(name), Expr::Num(F64(i))) = (&**obj, &**index) else {
        return None;
    };
    // Only a literal: copying a nested aggregate out of a shared one would
    // undo the sharing.
    let item = table.get(name)?.get(*i as usize)?;
    item.is_pure_literal().then(|| item.clone())
}

// -- switch generation -------------------------------------------------------
//
// A match compiles to a chain of `if`/`else if`, one test per arm, so reaching
// the sixth variant of a six-variant enum performs six comparisons. Where every
// test in a chain compares the *same* expression against a literal, the chain
// is a `switch` — one dispatch instead of a scan, and one mention of the
// discriminant instead of one per arm.
//
// Recognising the shape here rather than in the backend means it applies
// whatever produced the chain, and after the peepholes and local cleanup have
// had their say — by which point the discriminant is a settled expression like
// `s_0[0]` rather than a temporary that still has to be matched through.

/// A chain of at least this many literal tests is worth a `switch`. Two cases
/// print shorter as an `if`/`else`.
const MIN_SWITCH_CASES: usize = 3;

/// The discriminant and the literal, for a test of the form `x === 1`.
fn equality_test(e: &Expr) -> Option<(&Expr, &Expr)> {
    let Expr::Binary {
        op: BinOp::StrictEq,
        lhs,
        rhs,
    } = e
    else {
        return None;
    };
    if !rhs.is_pure_literal() || matches!(**rhs, Expr::Ident(_)) {
        return None;
    }
    // A discriminant is read once per dispatch, so it has to be free of
    // effects and cheap to name.
    if !lhs.is_pure() {
        return None;
    }
    Some((lhs, rhs))
}

/// The literals one arm accepts, in order: never none.
struct Labels<'a> {
    rest: Vec<&'a Expr>,
    last: &'a Expr,
}

impl<'a> Labels<'a> {
    fn iter(&self) -> impl Iterator<Item = &'a Expr> + '_ {
        self.rest.iter().copied().chain([self.last])
    }
}

/// The discriminant and literals one arm accepts: `x === 1` gives one,
/// `x === 1 || x === 2` gives two, all against the same discriminant, which is
/// `disc` where the arm isn't the first.
fn case_labels<'a>(test: &'a Expr, disc: Option<&'a Expr>) -> Option<(&'a Expr, Labels<'a>)> {
    if let Expr::Binary {
        op: BinOp::Or,
        lhs,
        rhs,
    } = test
    {
        let (d, mut out) = case_labels(lhs, disc)?;
        let (d, more) = case_labels(rhs, Some(d))?;
        out.rest.push(out.last);
        out.rest.extend(more.rest);
        out.last = more.last;
        return Some((d, out));
    }
    let (d, lit) = equality_test(test)?;
    match disc {
        Some(seen) if !seen.same_as(d) => None,
        _ => Some((
            d,
            Labels {
                rest: Vec::new(),
                last: lit,
            },
        )),
    }
}

/// Rewrites `return d === 1 ? a : d === 2 ? b : c` into a `switch`.
///
/// The same chain as below, after folding has turned each arm's `return` into
/// an arm of a conditional. It is compact, and it is a linear scan: ten arms
/// means up to ten comparisons where a `switch` is one dispatch. Only the
/// `return` form is taken, because there each case is a `return` and needs no
/// `break`, so the switch is barely longer than the chain it replaces.
fn cond_chain_to_switch(s: Stmt) -> Stmt {
    let Stmt::Return(Some(Expr::Cond { test, cons, alt })) = &s else {
        return s;
    };
    let Some((disc, labels)) = case_labels(test, None) else {
        return s;
    };

    let mut arms: Vec<(Labels, &Expr)> = vec![(labels, cons)];
    let mut cursor = &**alt;
    let default: &Expr = loop {
        let Expr::Cond { test, cons, alt } = cursor else {
            break cursor;
        };
        let Some((_, labels)) = case_labels(test, Some(disc)) else {
            return s;
        };
        arms.push((labels, cons));
        cursor = alt;
    };
    if arms.len() < MIN_SWITCH_CASES {
        return s;
    }
    if !distinct(&arms) {
        return s;
    }

    let mut cases: Vec<(Option<Expr>, Vec<Stmt>)> = Vec::new();
    for (labels, value) in &arms {
        for l in &labels.rest {
            cases.push((Some((*l).clone()), Vec::new()));
        }
        cases.push((
            Some(labels.last.clone()),
            vec![Stmt::Return(Some((*value).clone()))],
        ));
    }
    cases.push((None, vec![Stmt::Return(Some(default.clone()))]));
    Stmt::Switch {
        disc: disc.clone(),
        cases,
    }
}

/// Whether no literal appears in two arms. A repeated `case` is a syntax
/// error, not a fallthrough.
///
/// One table lookup per label: a match over a few thousand variants used to
/// compare every label against every one before it.
fn distinct<T>(arms: &[(Labels, T)]) -> bool {
    let mut seen: HashSet<LiteralKey<'_>> = HashSet::default();
    for (labels, _) in arms {
        for l in labels.iter() {
            // A `NaN` label is keyed by its bits, so two of them keep the chain.
            // No pattern can be one: a float pattern is a literal.
            match LiteralKey::of(l) {
                Some(key) => {
                    if !seen.insert(key) {
                        return false;
                    }
                }
                // `equality_test` lets only literals through, so this is not
                // reached; answering "not distinct" keeps the chain as it was.
                None => return false,
            }
        }
    }
    true
}

/// A literal, as [`Expr::same_as`] compares it: two labels are the same case
/// exactly when their keys are equal.
#[derive(PartialEq, Eq, Hash)]
enum LiteralKey<'a> {
    /// The bits of a number, with `-0` folded into `0` because `-0 === 0`.
    Num(u64),
    BigInt(&'a str),
    Str(&'a str),
    Bool(bool),
    Null,
    Undefined,
}

impl LiteralKey<'_> {
    fn of(e: &Expr) -> Option<LiteralKey<'_>> {
        Some(match e {
            Expr::Num(F64(n)) if *n == 0.0 => LiteralKey::Num(0f64.to_bits()),
            Expr::Num(F64(n)) => LiteralKey::Num(n.to_bits()),
            Expr::BigInt(s) => LiteralKey::BigInt(s),
            Expr::Str(s) => LiteralKey::Str(s),
            Expr::Bool(b) => LiteralKey::Bool(*b),
            Expr::Null => LiteralKey::Null,
            Expr::Undefined => LiteralKey::Undefined,
            _ => return None,
        })
    }
}

/// Rewrites an `if`/`else if` chain over one discriminant into a `switch`.
fn to_switch(s: Stmt) -> Stmt {
    let Stmt::If { cond, then, else_ } = &s else {
        return cond_chain_to_switch(s);
    };
    let Some((disc, labels)) = case_labels(cond, None) else {
        return s;
    };

    // Walk the chain, collecting each arm's labels, and stop at whatever the
    // final `else` turns out to be.
    let mut arms: Vec<(Labels, &Vec<Stmt>)> = vec![(labels, then)];
    let mut cursor = else_;
    let default: &[Stmt] = loop {
        match cursor.as_slice() {
            [Stmt::If { cond, then, else_ }] => {
                let Some((_, labels)) = case_labels(cond, Some(disc)) else {
                    return s;
                };
                arms.push((labels, then));
                cursor = else_;
            }
            rest => break rest,
        }
    };
    if arms.len() < MIN_SWITCH_CASES {
        return s;
    }

    if !distinct(&arms) {
        return s;
    }

    let mut cases: Vec<(Option<Expr>, Vec<Stmt>)> = Vec::new();
    for (labels, body) in &arms {
        // Several literals reaching one body are several empty cases falling
        // through into it.
        for l in &labels.rest {
            cases.push((Some((*l).clone()), Vec::new()));
        }
        cases.push((Some(labels.last.clone()), switch_body(body)));
    }
    // An empty `default` is one that does nothing, as the chain without a
    // final `else` did.
    cases.push((None, switch_body(default)));
    Stmt::Switch {
        disc: disc.clone(),
        cases: merge_equal_cases(cases),
    }
}

/// Turns runs of cases with the same body into one body reached by several
/// labels.
///
/// Arms that do the same thing are ordinary — a five-variant enum where four
/// variants are handled alike writes the same body four times, and each copy
/// is real output. Emptying all but the last makes them fall through to it,
/// which is what the source said in the first place.
///
/// Only a body ending in a jump may be shared this way. One that runs on would
/// reach the *next* case's body rather than its own once emptied, which is a
/// different program.
fn merge_equal_cases(cases: Vec<(Option<Expr>, Vec<Stmt>)>) -> Vec<(Option<Expr>, Vec<Stmt>)> {
    let printed: Vec<String> = cases.iter().map(|(_, b)| print(b, false)).collect();
    let mut out: Vec<(Option<Expr>, Vec<Stmt>)> = Vec::with_capacity(cases.len());
    for (i, (label, body)) in cases.into_iter().enumerate() {
        let same_as_next = printed
            .get(i.saturating_add(1))
            .is_some_and(|next| printed.get(i).is_some_and(|here| next == here));
        // Every body is `switch_body`'s, which ends in a jump, and the default
        // comes last, so a body the next one repeats is a labelled one.
        if same_as_next {
            out.push((label, Vec::new()));
        } else {
            out.push((label, body));
        }
    }
    out
}

/// A case body, wrapped so it is its own scope and cannot run on.
///
/// Both halves matter. Cases share one lexical scope, so two of them declaring
/// the same name is a `SyntaxError` — and worse, `rename_scope` gives each case
/// a cloned map, so the mangler can produce that collision in a release build
/// while debug passes. And a case that does not end in a jump falls into the
/// next one.
fn switch_body(body: &[Stmt]) -> Vec<Stmt> {
    let mut out = if body.iter().any(|s| matches!(s, Stmt::Var { .. })) {
        vec![Stmt::Block(body.to_vec())]
    } else {
        body.to_vec()
    };
    if !ends_in_jump(body) {
        out.push(Stmt::Break);
    }
    out
}

fn ends_in_jump(body: &[Stmt]) -> bool {
    match body.last() {
        Some(Stmt::Return(_) | Stmt::Throw(_) | Stmt::Break | Stmt::Continue) => true,
        Some(Stmt::Block(inner)) => ends_in_jump(inner),
        _ => false,
    }
}

/// Applies `to_switch` everywhere a statement can appear.
///
/// Conversion happens *before* the recursion, not after. A chain is a single
/// `if` whose `else` holds the next one, so rewriting the inside first turns
/// the tail into a `Switch` — and the head can no longer see a chain to join.
/// The visible symptom is a five-arm match compiling to two `if`s and a
/// three-case switch instead of one five-case switch.
fn switches(body: Vec<Stmt>) -> Vec<Stmt> {
    body.into_iter()
        .map(|s| match to_switch(s) {
            Stmt::If { cond, then, else_ } => Stmt::If {
                cond,
                then: switches(then),
                else_: switches(else_),
            },
            Stmt::While { cond, body } => Stmt::While {
                cond,
                body: switches(body),
            },
            Stmt::Block(b) => Stmt::Block(switches(b)),
            Stmt::Func {
                name,
                params,
                body,
                is_async,
            } => Stmt::Func {
                name,
                params,
                body: switches(body),
                is_async,
            },
            Stmt::Switch { disc, cases } => Stmt::Switch {
                disc,
                cases: cases.into_iter().map(|(t, b)| (t, switches(b))).collect(),
            },
            other => other,
        })
        .collect()
}

// -- local cleanup -----------------------------------------------------------
//
// Dead code elimination below works on top-level declarations. This works
// inside a function body, where the backend leaves a temporary for every match
// scrutinee, every value-position branch and every pattern binding.
//
// A whole function body is treated as one scope. That is sound because the
// backend names locals from a per-function counter (`generate::local_name`) and
// temporaries from a per-function sequence, so no name is declared twice —
// which `declared` checks rather than assumes.

#[derive(Default)]
struct LocalFacts {
    /// What is known about each name the body mentions, in one entry per name.
    /// There used to be five maps, each keyed by its own copy of the name.
    names: HashMap<String, NameFacts>,
    /// How many loops and closures enclose the point being walked.
    depth: u32,
    /// A count of the events below, in the order the body runs them.
    clock: u32,
    /// When each call, `await` and write into an object happens. Any of them
    /// may change what a read of an object's storage answers: the runtime
    /// writes into a list nothing else holds rather than copying it.
    barriers: Vec<u32>,
    /// The position in the body of the statement being walked, which
    /// [`clean_body`] sets.
    top: u32,
}

/// What [`LocalFacts`] knows about one name. A count of zero is a name that
/// was never declared, assigned or read.
#[derive(Default, Clone, Copy)]
struct NameFacts {
    /// How many times the name is *declared*. Anything but once disqualifies
    /// it: the pass reasons about one binding, not a name.
    declared: u32,
    /// How many times the name is assigned. Assigned exactly once, a
    /// declaration and its assignment are one binding written apart; assigned
    /// at all, a name is neither an alias nor removable and its declaration
    /// has to stay even when nothing reads it.
    ///
    /// There used to be a `HashSet` of assigned names beside the counts,
    /// holding exactly the names counted here. The two gated different
    /// decisions — the set gated `depends_on_assigned`, which is the soundness
    /// condition for moving a value across a reassignment, and the counts
    /// gated `merge_declarations` — so a name in one and not the other was the
    /// tail-call-loop miscompile this pass exists to avoid.
    assigns: u32,
    /// How many times the name is *read*.
    uses: u32,
    /// The depth the name was last declared at, and the deepest any read of
    /// it sits. A value read deeper than it was bound would, if moved to its
    /// use, be computed once per iteration or once per call instead of once.
    decl_depth: u32,
    use_depth: u32,
    /// When the name was last bound, and when it was last read, by
    /// [`LocalFacts::clock`].
    bound_at: u32,
    read_at: u32,
    /// The positions in the body of the first and the last statements that
    /// mention the name, by [`LocalFacts::top`].
    first_top: u32,
    last_top: u32,
}

impl LocalFacts {
    /// Applies `f` to the entry for `name`, made on first sight. `get_mut`
    /// before `insert` rather than `entry`: the entry API needs an owned key
    /// whether or not the name is already there, and this runs over every
    /// identifier of every body, four times a body. A name is spelled once
    /// here however often it occurs.
    fn note(&mut self, name: &str, f: impl FnOnce(&mut NameFacts)) {
        if let Some(n) = self.names.get_mut(name) {
            n.last_top = self.top;
            f(n);
        } else {
            let mut n = NameFacts {
                first_top: self.top,
                last_top: self.top,
                ..NameFacts::default()
            };
            f(&mut n);
            self.names.insert(name.to_string(), n);
        }
    }

    fn read(&mut self, name: &str) {
        let d = self.depth;
        self.clock += 1;
        let at = self.clock;
        self.note(name, |n| {
            n.uses += 1;
            n.use_depth = n.use_depth.max(d);
            n.read_at = at;
        });
    }

    /// The name's value has been computed and stored.
    fn bound(&mut self, name: &str) {
        self.clock += 1;
        let at = self.clock;
        self.note(name, |n| n.bound_at = at);
    }

    fn barrier(&mut self) {
        self.clock += 1;
        self.barriers.push(self.clock);
    }

    fn declare(&mut self, name: &str) {
        let d = self.depth;
        self.note(name, |n| {
            n.declared += 1;
            n.decl_depth = d;
        });
    }

    fn assign(&mut self, name: &str) {
        self.note(name, |n| n.assigns += 1);
    }

    fn get(&self, name: &str) -> NameFacts {
        self.names.get(name).copied().unwrap_or_default()
    }

    /// How many times `name` is declared.
    fn declared(&self, name: &str) -> u32 {
        self.get(name).declared
    }

    /// How many times `name` is assigned.
    fn assigns(&self, name: &str) -> u32 {
        self.get(name).assigns
    }

    /// How many times `name` is read.
    fn uses(&self, name: &str) -> u32 {
        self.get(name).uses
    }

    /// Whether every read of `name` sits no deeper than its binding.
    fn read_where_bound(&self, name: &str) -> bool {
        let n = self.get(name);
        n.use_depth <= n.decl_depth
    }

    /// Whether a name is ever the target of an assignment.
    fn is_assigned(&self, name: &str) -> bool {
        self.assigns(name) > 0
    }

    /// Whether a call, an `await` or a write into an object runs between
    /// where `name` is bound and where it is last read.
    fn barrier_before_read(&self, n: NameFacts) -> bool {
        let next = self.barriers.partition_point(|&b| b <= n.bound_at);
        self.barriers.get(next).is_some_and(|&b| b < n.read_at)
    }
}

/// Whether an expression reads out of an object: an index or a member. What
/// such a read answers can change while the object lives, because a list
/// nothing else holds is written into in place — so it moves only to a use
/// that no barrier (see [`LocalFacts::barriers`]) runs before. A closure's
/// body is not entered: moving a closure moves no read. Nor is a read out of
/// one of the shared `constants`, which no one ever holds alone.
fn reads_storage(e: &Expr, constants: &HashMap<String, Vec<Expr>>) -> bool {
    let mut found = ReadsStorage(false, constants);
    found.expr(e);
    found.0
}

struct ReadsStorage<'c>(bool, &'c HashMap<String, Vec<Expr>>);

/// The object at the bottom of a chain of indexes and members.
fn storage_root(e: &Expr) -> &Expr {
    match e {
        Expr::Index { obj, .. } | Expr::Member { obj, .. } => storage_root(obj),
        _ => e,
    }
}

impl<'a> Visit<'a> for ReadsStorage<'_> {
    fn expr(&mut self, e: &'a Expr) {
        match e {
            Expr::Index { .. } | Expr::Member { .. } => match storage_root(e) {
                Expr::Ident(name) if self.1.contains_key(name) => e.visit_children(self),
                _ => self.0 = true,
            },
            Expr::Arrow { .. } | Expr::ArrowBlock { .. } => {}
            _ => e.visit_children(self),
        }
    }
}

/// The identifiers an expression reads: every name in it but the target of a
/// plain assignment, which is written rather than read. Used to check that
/// nothing it depends on is reassigned between where it is bound and where it
/// would be moved to.
fn reads_of<'a>(e: &'a Expr, out: &mut HashSet<&'a str>) {
    Reads(out).expr(e);
}

/// The walk behind [`reads_of`]: the reads [`LocalFacts`] counts, borrowed.
struct Reads<'s, 'a>(&'s mut HashSet<&'a str>);

impl<'a> Visit<'a> for Reads<'_, 'a> {
    fn expr(&mut self, e: &'a Expr) {
        match e {
            Expr::Ident(name) => {
                self.0.insert(name);
            }
            Expr::Assign { target, value } if matches!(&**target, Expr::Ident(_)) => {
                self.expr(value);
            }
            _ => e.visit_children(self),
        }
    }
}

impl<'a> Visit<'a> for LocalFacts {
    fn expr(&mut self, e: &'a Expr) {
        match e {
            Expr::Ident(name) => self.read(name),
            // The target of a plain assignment is written, not read.
            Expr::Assign { target, value } => {
                match &**target {
                    Expr::Ident(name) => self.assign(name),
                    place => self.expr(place),
                }
                self.expr(value);
                if !matches!(&**target, Expr::Ident(_)) {
                    self.barrier();
                }
            }
            // A closure body runs an unknown number of times, so anything read
            // inside it counts as read deeper than the enclosing code.
            Expr::Arrow { params, .. } | Expr::ArrowBlock { params, .. } => {
                params.iter().for_each(|p| self.declare(p));
                self.depth += 1;
                e.visit_children(self);
                self.depth -= 1;
            }
            // After the operands, which run first.
            Expr::Call { .. } | Expr::Await(_) => {
                e.visit_children(self);
                self.barrier();
            }
            _ => e.visit_children(self),
        }
    }

    fn stmt(&mut self, s: &'a Stmt) {
        match s {
            Stmt::Var { name, .. } => {
                self.declare(name);
                s.visit_children(self);
                self.bound(name);
                return;
            }
            Stmt::Func { name, params, .. } => {
                self.declare(name);
                params.iter().for_each(|p| self.declare(p));
            }
            Stmt::While { cond, body } => {
                self.expr(cond);
                self.depth += 1;
                body.iter().for_each(|s| self.stmt(s));
                self.depth -= 1;
                return;
            }
            _ => {}
        }
        s.visit_children(self);
    }
}

/// Where a substitution's values come from, and whether pasting one consumes
/// it.
///
/// A value bound to a name that is read once may be *moved* to that read rather
/// than copied there. Copying is what a substitution normally has to do — a
/// name read twice needs its value twice — so the moving form carries the set of
/// names its caller has proved single-read, and every other name is still
/// copied.
enum Subst<'a> {
    Copying(&'a HashMap<String, Expr>),
    /// Copying, and removing the declarations of the names in the set as it
    /// goes, which is a [`DropBindings`] in the same rebuild of the body. A
    /// value that still has work to do stays as a bare expression statement.
    CopyingAndDropping(&'a HashMap<String, Expr>, &'a HashSet<String>),
    Moving {
        values: &'a mut HashMap<String, Expr>,
        movable: &'a HashSet<String>,
    },
}

impl Subst<'_> {
    fn value(&mut self, name: &str) -> Option<Expr> {
        match self {
            Subst::Copying(map) | Subst::CopyingAndDropping(map, _) => map.get(name).cloned(),
            Subst::Moving { values, movable } => {
                if movable.contains(name) {
                    values.remove(name)
                } else {
                    values.get(name).cloned()
                }
            }
        }
    }
}

impl Subst<'_> {
    /// One statement of a block, rewritten, or `None` when it goes.
    fn kept(&mut self, s: Stmt) -> Option<Stmt> {
        let Subst::CopyingAndDropping(_, drop) = *self else {
            return Some(self.stmt(s));
        };
        match s {
            Stmt::Var { name, init, .. } if drop.contains(&name) => {
                match init.map(|e| self.expr(e)) {
                    Some(e) if !e.is_pure() => Some(Stmt::Expr(e)),
                    _ => None,
                }
            }
            other => Some(self.stmt(other)),
        }
    }
}

impl Rewrite for Subst<'_> {
    fn block(&mut self, body: Vec<Stmt>) -> Vec<Stmt> {
        body.into_iter().filter_map(|s| self.kept(s)).collect()
    }

    fn expr(&mut self, e: Expr) -> Expr {
        match e {
            Expr::Ident(name) => match self.value(&name) {
                Some(v) => v,
                None => Expr::Ident(name),
            },
            // The target names a storage location, not a value, so it is never
            // rewritten — only what is assigned to it.
            Expr::Assign { target, value } if matches!(&*target, Expr::Ident(_)) => Expr::Assign {
                target,
                value: rewrite_boxed(value, |e| self.expr(e)),
            },
            // Rebuilding may leave an arrow body that is one `return`, which is
            // the concise form.
            other => concise(simplified(other.map_children(self))),
        }
    }
}

/// Removes the declarations `drop` names. Each holds a pure value (see
/// [`collect_aggregates`]), so nothing is left of it.
fn drop_bindings(body: Vec<Stmt>, drop: &HashSet<String>) -> Vec<Stmt> {
    DropBindings(drop).block(body)
}

struct DropBindings<'a>(&'a HashSet<String>);

impl Rewrite for DropBindings<'_> {
    fn block(&mut self, body: Vec<Stmt>) -> Vec<Stmt> {
        let mut out = Vec::with_capacity(body.len());
        for s in body {
            out.push(match s {
                Stmt::Var { name, .. } if self.0.contains(&name) => continue,
                other => self.stmt(other),
            });
        }
        out
    }

    /// The same removal, inside the closures an expression holds — which is
    /// where `Cleanup` also looks, and a binding it marked dead there has to
    /// actually go.
    fn expr(&mut self, e: Expr) -> Expr {
        match e {
            Expr::Assign { target, value } => Expr::Assign {
                target,
                value: rewrite_boxed(value, |e| self.expr(e)),
            },
            // Rebuilding may leave a body that is one `return`, which is the
            // concise form — the same collapse `Subst` makes.
            other => concise(other.map_children(self)),
        }
    }
}

fn collect_cleanup(
    body: &[Stmt],
    facts: &LocalFacts,
    constants: &HashMap<String, Vec<Expr>>,
    map: &mut HashMap<String, Expr>,
    dead: &mut HashSet<String>,
) {
    let mut c = Cleanup {
        facts,
        constants,
        map,
        dead,
        storage: HashSet::default(),
    };
    body.iter().for_each(|s| c.stmt(s));
}

/// Decides, for every binding in a body, whether it goes and what replaces its
/// reads.
///
/// A lambda's body is a statement list like any other, and it is where
/// inlining leaves the most bindings behind — but it hangs off an
/// *expression*, so the walk goes through expressions as well as statements.
/// The facts were collected over the whole body, including the closures, so
/// everything decided here is decided on the same information.
struct Cleanup<'a> {
    facts: &'a LocalFacts,
    /// The module's shared constant aggregates, by name.
    constants: &'a HashMap<String, Vec<Expr>>,
    map: &'a mut HashMap<String, Expr>,
    dead: &'a mut HashSet<String>,
    /// The values moved so far that read out of an object, so that a value
    /// one of them moves into is known to read out of one too.
    storage: HashSet<String>,
}

impl<'a> Visit<'a> for Cleanup<'_> {
    fn stmt(&mut self, s: &'a Stmt) {
        if let Stmt::Var { name, init, .. } = s {
            let facts = self.facts;
            let n = facts.get(name);
            // A name declared twice, or ever assigned, is not one binding
            // and nothing here applies to it.
            if n.declared != 1 || n.assigns > 0 {
                return;
            }
            // A value moved to its use is computed there, so a read out of an
            // object — its own, or one a value already moved into it holds —
            // must not have a barrier to cross on the way. Asked only where
            // the answer decides something, since it walks the value.
            let storage = |c: &Self| {
                init.as_ref()
                    .is_some_and(|e| reads_storage(e, c.constants) || reads_any(e, &c.storage))
            };
            let moved = match init {
                _ if facts.barrier_before_read(n) && storage(self) => false,
                // Never read: the binding goes, and the value with it when
                // it has nothing to do.
                _ if n.uses == 0 => {
                    self.dead.insert(name.clone());
                    false
                }
                // An alias to a name that is never reassigned denotes the
                // same value everywhere the alias does, however often it
                // is read. This is the `const t = x;` the backend emits
                // before every match.
                Some(Expr::Ident(src))
                    if !facts.is_assigned(src) && matches!(facts.declared(src), 0 | 1) =>
                {
                    self.map.insert(name.clone(), Expr::Ident(src.clone()));
                    self.dead.insert(name.clone());
                    true
                }
                // Read exactly once, so moving the value to its use
                // duplicates nothing. Three conditions make the move
                // legal:
                //
                //  * the value is pure, so running it later — or, if the
                //    use is under a branch, not at all — is unobservable;
                //  * nothing it reads is ever reassigned, which is what
                //    stops a tail-call loop's rebinding from being read
                //    after the parameter it names has moved on;
                //  * the use is no deeper than the binding, so the work
                //    does not move inside a loop or a closure.
                Some(e)
                    if n.uses == 1
                        && e.is_pure()
                        && n.use_depth <= n.decl_depth
                        && !depends_on_assigned(e, facts) =>
                {
                    self.map.insert(name.clone(), e.clone());
                    self.dead.insert(name.clone());
                    true
                }
                _ => false,
            };
            // Only a value that moves carries its reads to where it is read;
            // one that stays was read where it is bound.
            if moved && storage(self) {
                self.storage.insert(name.clone());
            }
        }
        s.visit_children(self);
    }
}

/// Whether any name this expression reads is reassigned somewhere in the body.
///
/// This is what makes moving a value to its use safe in a tail-call loop:
/// `const t = n - 1; n = t;` must not become `n = n - 1` if any read of `t`
/// sits after the assignment.
fn depends_on_assigned(e: &Expr, facts: &LocalFacts) -> bool {
    reads_one_of(e, |n| facts.is_assigned(n))
}

/// Whether this expression reads any of `names`.
fn reads_any(e: &Expr, names: &HashSet<String>) -> bool {
    !names.is_empty() && reads_one_of(e, |n| names.contains(n))
}

/// Whether any name [`reads_of`] would collect from `e` answers `true`. Stops
/// at the first, and collects nothing.
fn reads_one_of(e: &Expr, wanted: impl Fn(&str) -> bool) -> bool {
    let mut found = ReadsOneOf(wanted, false);
    found.expr(e);
    found.1
}

struct ReadsOneOf<F>(F, bool);

impl<'a, F: Fn(&str) -> bool> Visit<'a> for ReadsOneOf<F> {
    fn expr(&mut self, e: &'a Expr) {
        if self.1 {
            return;
        }
        match e {
            Expr::Ident(name) => self.1 = (self.0)(name),
            Expr::Assign { target, value } if matches!(&**target, Expr::Ident(_)) => {
                self.expr(value);
            }
            _ => e.visit_children(self),
        }
    }
}

/// Substitutes the map into its own values, so one pass over the body
/// suffices.
///
/// This has to reach *inside* a value, not merely follow `a -> b -> c`. Both
/// halves of
///
/// ```js
/// const t = o;          // t -> o
/// const v = t[1];       // v -> t[1]
/// ```
///
/// are collected in one round, and `v` must resolve to `o[1]`: substituting
/// `t[1]` verbatim would name a binding that this same round removes.
/// A resolved value is *moved* to the one place that reads it rather than
/// copied there, wherever that is provably the only place left.
///
/// A binding read once in the whole body, from inside another binding's value,
/// has no reader left once that value has been pasted: its own declaration is
/// in the same round's `dead` set and goes with the rest, and its one read went
/// with the declaration that held it. Copying instead would make a chain of `n`
/// such bindings — which is what a long `let` chain lowers to — cost `n²` nodes
/// to build and `n²` more to drop, for a result that is `n` nodes long.
///
/// The names this holds of are exactly the ones a resolution is allowed to take
/// out of `done` rather than clone, and they are the ones absent from the map
/// it leaves behind. That absence is what the caller wants: substituting them
/// back into the body would paste into declarations the same round removes.
fn movable_values(map: &HashMap<String, Expr>, facts: &LocalFacts) -> HashSet<String> {
    let mut refs: HashMap<&str, usize> = HashMap::default();
    for value in map.values() {
        let mut reads = HashSet::default();
        reads_of(value, &mut reads);
        for r in reads {
            if let Some((name, _)) = map.get_key_value(r) {
                *refs.entry(name.as_str()).or_insert(0) += 1;
            }
        }
    }
    refs.into_iter()
        .filter(|&(name, n)| n == 1 && facts.uses(name) == 1)
        .map(|(name, _)| name.to_string())
        .collect()
}

/// `map` substituted into itself. Reads `map` only, so trying a resolution
/// costs no copy of it.
fn resolve_map(map: &HashMap<String, Expr>, facts: &LocalFacts) -> HashMap<String, Expr> {
    let movable = movable_values(map, facts);
    let mut done: HashMap<String, Expr> = HashMap::default();
    let mut taken: HashSet<String> = HashSet::default();
    let mut visiting: HashSet<String> = HashSet::default();
    for (name, raw) in map {
        resolve_one(
            name,
            raw,
            map,
            &movable,
            &mut done,
            &mut taken,
            &mut visiting,
        );
    }
    done
}

/// Leaves `done[name]` holding `name`'s resolved value, unless `name` is
/// movable and its one reader has already taken it.
fn resolve_one(
    name: &str,
    raw: &Expr,
    map: &HashMap<String, Expr>,
    movable: &HashSet<String>,
    done: &mut HashMap<String, Expr>,
    taken: &mut HashSet<String>,
    visiting: &mut HashSet<String>,
) {
    if done.contains_key(name) || taken.contains(name) {
        return;
    }
    let raw = raw.clone();
    // A binding cannot name itself — that would not have run.
    crate::diagnostics::invariant(
        visiting.insert(name.to_string()),
        "a binding never reads itself",
    );

    let mut reads = HashSet::default();
    reads_of(&raw, &mut reads);
    // Sorted, so the order values are resolved in cannot depend on hash order.
    let mut reads: Vec<(&String, &Expr)> = reads
        .into_iter()
        .filter_map(|r| map.get_key_value(r))
        .collect();
    reads.sort_by_key(|(r, _)| *r);
    for (r, value) in &reads {
        resolve_one(r, value, map, movable, done, taken, visiting);
    }
    visiting.remove(name);

    // A movable value leaves `done` for the one place that reads it, so the
    // name it was under is settled and must not be resolved a second time.
    // Everything else stays where it is and is copied, as a substitution
    // normally must.
    for (r, _) in &reads {
        if movable.contains(*r) {
            crate::diagnostics::invariant(
                done.contains_key(*r),
                "a value read once is resolved where it is read",
            );
            taken.insert((*r).clone());
        }
    }
    let out = if reads.is_empty() {
        raw
    } else {
        Subst::Moving {
            values: done,
            movable,
        }
        .expr(raw)
    };
    done.insert(name.to_string(), out);
}

/// `let x; x = e;` is `const x = e`.
///
/// The backend declares a slot before a branch and assigns it inside, because
/// the branches are statements. Once folding has turned a branch into an
/// expression — or removed all but one of them — the two halves sit next to
/// each other, and rejoining them is what lets everything else here apply:
/// until it happens the name is "assigned", which disqualifies it from every
/// rule above.
fn merge_declarations(body: &mut Vec<Stmt>, facts: &LocalFacts) -> bool {
    let mut changed = false;
    for s in body.iter_mut() {
        changed |= match s {
            Stmt::If { then, else_, .. } => {
                merge_declarations(then, facts) | merge_declarations(else_, facts)
            }
            Stmt::While { body, .. } => merge_declarations(body, facts),
            Stmt::Block(b) => merge_declarations(b, facts),
            Stmt::Func { body, .. } => merge_declarations(body, facts),
            Stmt::Switch { cases, .. } => cases
                .iter_mut()
                .fold(false, |a, (_, b)| a | merge_declarations(b, facts)),
            _ => false,
        };
    }

    let mut i = 0;
    while i + 1 < body.len() {
        let next = i + 1;
        let Some(
            [Stmt::Var {
                kind: kind @ VarKind::Let,
                name,
                init: init @ None,
            }, Stmt::Expr(Expr::Assign { target, value })],
        ) = body.get_mut(i..=next)
        else {
            i = next;
            continue;
        };
        // Assigned anywhere else and the slot is genuinely a slot.
        if !matches!(&**target, Expr::Ident(t) if t == name) || facts.assigns(name) != 1 {
            i = next;
            continue;
        }
        *kind = VarKind::Const;
        *init = Some(std::mem::replace(&mut **value, Expr::Null));
        body.remove(next);
        changed = true;
        i = next;
    }
    changed
}

/// Renames a slot: both the reads of it and the assignments to it.
///
/// `subst_expr` deliberately leaves assignment targets alone, because it
/// substitutes *values*. This renames the storage itself.
fn rename_slot(body: Vec<Stmt>, from: &str, to: &str) -> Vec<Stmt> {
    let mut map = HashMap::default();
    map.insert(from.to_string(), Expr::ident(to.to_string()));
    Retarget { from, to }.block(Subst::Copying(&map).block(body))
}

/// The assignments to a slot, and its declaration, moved to another name.
struct Retarget<'a> {
    from: &'a str,
    to: &'a str,
}

impl Rewrite for Retarget<'_> {
    /// Only statements assign, so no expression is entered.
    fn expr(&mut self, e: Expr) -> Expr {
        e
    }

    fn stmt(&mut self, s: Stmt) -> Stmt {
        match s {
            // The declaration is the slot, so it is renamed too. Where the caller
            // has already removed it this matches nothing.
            Stmt::Var { kind, name, init } if name == self.from => Stmt::Var {
                kind,
                name: self.to.to_string(),
                init,
            },
            Stmt::Expr(Expr::Assign { target, value }) => {
                let target = match *target {
                    Expr::Ident(n) if n == self.from => Expr::ident(self.to.to_string()),
                    other => other,
                };
                Stmt::Expr(Expr::Assign {
                    target: Box::new(target),
                    value,
                })
            }
            // A nested function is not entered.
            s @ Stmt::Func { .. } => s,
            other => other.map_children(self),
        }
    }
}

/// Collapses `let a; <branches assigning a>; b = a;` into branches that assign
/// `b` directly.
///
/// A value-position `match` inside another one produces exactly this: the
/// inner match fills its own slot, and the outer one then copies it across.
/// Neither slot is anything but a temporary, so there is no reason for two.
fn coalesce_copies(body: &mut Vec<Stmt>, facts: &LocalFacts) -> bool {
    for s in body.iter_mut() {
        let changed = match s {
            Stmt::If { then, else_, .. } => {
                coalesce_copies(then, facts) | coalesce_copies(else_, facts)
            }
            Stmt::While { body, .. } => coalesce_copies(body, facts),
            Stmt::Block(b) => coalesce_copies(b, facts),
            Stmt::Func { body, .. } => coalesce_copies(body, facts),
            Stmt::Switch { cases, .. } => cases
                .iter_mut()
                .fold(false, |a, (_, b)| a | coalesce_copies(b, facts)),
            _ => false,
        };
        if changed {
            return true;
        }
    }

    for i in 0..body.len() {
        let Some(Stmt::Var {
            kind: VarKind::Let,
            name: from,
            init: None,
        }) = body.get(i)
        else {
            continue;
        };
        // Read exactly once, and written at least once, or there is nothing to
        // move.
        if facts.uses(from) != 1 || facts.assigns(from) == 0 {
            continue;
        }
        // The one read has to be the copy, and it has to sit in this same list
        // so that everything assigning `from` is between the two. The copy is
        // either into a slot that already exists, or into a fresh binding —
        // `?` produces the second, taking the value a `match` just filled in.
        //
        // The destination is read off the same statement that identifies the
        // copy, so there is no second match to keep in step with this one.
        let found = body
            .iter()
            .enumerate()
            .skip(i + 1)
            .find_map(|(j, s)| match s {
                Stmt::Expr(Expr::Assign { target, value }) => match (&**target, &**value) {
                    (Expr::Ident(t), Expr::Ident(v)) if v == from => Some((j, t.clone(), false)),
                    _ => None,
                },
                Stmt::Var {
                    name,
                    init: Some(Expr::Ident(v)),
                    ..
                } if v == from && name.starts_with('$') => Some((j, name.clone(), true)),
                _ => None,
            });
        let Some((j, to, declares)) = found else {
            continue;
        };
        // Only a temporary the backend made, never a name from the source.
        if !to.starts_with('$') {
            continue;
        }
        // The writes to `from` move up to where they are, so nothing between
        // the declaration and the copy may read or write the destination. What
        // happens to it outside that stretch is unaffected: every write being
        // moved still precedes the point the copy stood at.
        let mut region = LocalFacts::default();
        for s in body.get(i..j).unwrap_or_default() {
            region.stmt(s);
        }
        if region.uses(&to) > 0 || region.is_assigned(&to) {
            continue;
        }
        // A copy that declares its destination must be the only declaration of
        // it, since the renamed `let` takes that role.
        if declares && facts.declared(&to) != 1 {
            continue;
        }
        let from = from.clone();

        let mut rest: Vec<Stmt> = body.drain(i..).collect();
        rest.remove(j - i); // the copy
        if !declares {
            // The destination already has a declaration of its own, so this
            // one goes; otherwise it is kept and renamed into that role.
            rest.remove(0);
        }
        body.extend(rename_slot(rest, &from, &to));
        return true;
    }
    false
}

/// What one pass of [`clean_body`] did.
enum Cleaned {
    Nothing,
    Changed,
    /// Ended in the substitution, which left every statement of the body it
    /// did not rewrite exactly as the fold before it made it. `true` marks
    /// each statement it rewrote.
    Substituted(Vec<bool>),
}

/// One pass of local cleanup over a function body, which the caller runs
/// again while anything changes. A function holds no verbatim source, so the
/// facts see every name it mentions.
fn clean_body(body: &mut Vec<Stmt>, constants: &HashMap<String, Vec<Expr>>) -> Cleaned {
    let mut facts = LocalFacts::default();
    for s in body.iter() {
        facts.stmt(s);
        facts.top += 1;
    }
    if merge_declarations(body, &facts) {
        return Cleaned::Changed;
    }
    if coalesce_copies(body, &facts) {
        return Cleaned::Changed;
    }
    if read_through_locals(body, &facts, constants) {
        return Cleaned::Changed;
    }

    let mut map: HashMap<String, Expr> = HashMap::default();
    let mut dead: HashSet<String> = HashSet::default();
    collect_cleanup(body, &facts, constants, &mut map, &mut dead);
    if map.is_empty() && dead.is_empty() {
        return Cleaned::Nothing;
    }
    // A value may name a binding this same round removes, so the map is
    // substituted into itself before it is applied to the body.
    //
    // Resolution can turn a one-use substitution into a many-use one: `x` is
    // read once, but only to initialise an alias that is itself read five
    // times, and following the chain would paste `x`'s value at all five. That
    // is legal — the value is pure — but it is five allocations where there
    // was one. Only something free to copy may end up read more than once.
    //
    // Withdrawing such an entry has to happen *before* resolution rather than
    // after it, because resolution also pastes its value inside other entries:
    // dropping `t -> <expr>` while some `v -> t[1]` had already resolved to
    // `<expr>[1]` keeps the copy it was meant to prevent. So the two run
    // together until no entry overshoots — each pass withdraws at least one,
    // so it terminates.
    loop {
        let resolved = resolve_map(&map, &facts);
        let overshot: Vec<String> = resolved
            .iter()
            .filter(|(name, value)| !value.is_pure_literal() && facts.uses(name) > 1)
            .map(|(name, _)| name.clone())
            .collect();
        if overshot.is_empty() {
            map = resolved;
            break;
        }
        for name in overshot {
            map.remove(&name);
            dead.remove(&name);
        }
    }
    // Only an alias can overshoot, and the chain it follows ends at a value
    // read once, which never does and stays: the map can't empty here.

    // Only the statements that mention a name going are rewritten: every
    // other one would come out the same.
    let mut touched = vec![false; body.len()];
    for name in &dead {
        let n = facts.get(name);
        touched
            .iter_mut()
            .take(n.last_top as usize + 1)
            .skip(n.first_top as usize)
            .for_each(|t| *t = true);
    }
    let mut subst = Subst::CopyingAndDropping(&map, &dead);
    let taken = std::mem::take(body);
    let mut kept = Vec::with_capacity(taken.len());
    for (s, t) in taken.into_iter().zip(touched) {
        let s = if t { subst.kept(s) } else { Some(s) };
        if let Some(s) = s {
            body.push(s);
            kept.push(t);
        }
    }
    Cleaned::Substituted(kept)
}

// -- reading a local aggregate through to its uses -----------------------------
//
// A functional update leaves the aggregate it was built from behind:
//
//     const $t1=[n_1,2,'first'];
//     const m_3=[$t1[0],$t1[1],'second'];
//
// `$t1` exists only to be taken apart again, so where every use of it is a
// constant-index read the elements can go straight to those uses and the array
// never has to be built. That is one allocation per functional update, in a
// language where a functional update is the only way to change a field.
//
// Three conditions, and each of them is load-bearing:
//
//  * every use is `t[k]` with a literal `k` in range — a use of `t` itself
//    would need the array to exist;
//  * an element that is not a literal is extracted at most once, or one
//    allocation would become several — the same trap `clean_body`'s `overshot`
//    loop guards against;
//  * every read sits at the binding's own depth, so nothing moves inside a
//    loop or a closure. This is what keeps a *context* — an array the runtime
//    writes through — from being copied per call: a context read once, at its
//    own depth, is still exactly one array.

/// A table, printed, so two of them can be compared for a fixed point. The
/// order has to be stable or `two_checkouts_of_one_tree_build_identical_bytes`
/// would depend on how a hash map happened to iterate.
fn print_table(table: &HashMap<String, Vec<Expr>>) -> String {
    let mut names: Vec<&String> = table.keys().collect();
    names.sort();
    let mut out = String::new();
    for n in names {
        out.push_str(n);
        out.push('=');
        out.push_str(&print(&[Stmt::Expr(Expr::Array(table[n].clone()))], false));
        out.push(';');
    }
    out
}

/// What is known about a candidate aggregate after walking the body.
///
/// Escaping *settles* the matter, so the reads counted before it are no longer
/// worth anything. As a `bool` beside the map, "escaped, and here are its
/// reads" was representable and every consumer had to test both.
#[derive(Default)]
enum AggregateUse {
    /// How many times each slot is read, by slot.
    #[default]
    Unused,
    Reads(HashMap<usize, usize>),
    /// A use that is not a constant-index read.
    Escaped,
}

impl AggregateUse {
    /// The per-slot read counts, for an aggregate that has not escaped.
    fn reads(&self) -> Option<&HashMap<usize, usize>> {
        match self {
            AggregateUse::Reads(r) => Some(r),
            _ => None,
        }
    }

    fn record_read(&mut self, slot: usize) {
        match self {
            AggregateUse::Escaped => {}
            AggregateUse::Unused => {
                *self = AggregateUse::Reads([(slot, 1)].into_iter().collect());
            }
            AggregateUse::Reads(r) => *r.entry(slot).or_insert(0) += 1,
        }
    }

    /// Escaping is final: once the array itself is named, no later read makes
    /// it shareable again.
    fn escape(&mut self) {
        *self = AggregateUse::Escaped;
    }
}

fn read_through_locals(
    body: &mut Vec<Stmt>,
    facts: &LocalFacts,
    constants: &HashMap<String, Vec<Expr>>,
) -> bool {
    let mut cands: HashMap<String, Vec<Expr>> = HashMap::default();
    collect_aggregates(body, facts, &mut cands);
    if cands.is_empty() {
        return false;
    }

    let mut uses: HashMap<String, AggregateUse> = HashMap::default();
    for name in cands.keys() {
        uses.insert(name.clone(), AggregateUse::default());
    }
    let mut survey = Survey(&mut uses);
    body.iter().for_each(|s| survey.stmt(s));

    let mut table: HashMap<String, Vec<Expr>> = cands
        .into_iter()
        .filter(|(name, items)| {
            // `Reads` holds at least the read that made it.
            let Some(reads) = uses.get(name).and_then(|u| u.reads()) else {
                return false;
            };
            // Every read accounted for: `uses` counts bare reads of the name,
            // and each of ours is one, so a mismatch means something else read
            // it in a shape the survey did not recognise.
            if facts.uses(name) as usize != reads.values().sum::<usize>() {
                return false;
            }
            // A slot pasted to its read is computed there, so nothing it
            // reads may be reassigned: a tail-call loop rebinds its
            // parameters before the call that loops reads the slot. Nor may
            // a read out of an object have a barrier to cross on the way.
            let pinned = facts.barrier_before_read(facts.get(name));
            reads.iter().all(|(k, n)| {
                items.get(*k).is_some_and(|e| {
                    (e.is_pure_literal() || *n == 1)
                        && !depends_on_assigned(e, facts)
                        && !(pinned && reads_storage(e, constants))
                })
            })
        })
        .collect();
    if table.is_empty() {
        return false;
    }

    // A functional update reads one aggregate to build the next, so one
    // candidate's elements routinely read another — and the declarations all
    // go together. The values are resolved against each other first, or a
    // pasted element would name a binding that is about to disappear. A `const`
    // can only read what came before it, so this cannot cycle.
    for _ in 0..table.len() {
        let snapshot = table.clone();
        let next: HashMap<String, Vec<Expr>> = snapshot
            .iter()
            .map(|(name, items)| {
                let items = items
                    .iter()
                    .map(|e| Extract(&snapshot).expr(e.clone()))
                    .collect::<Vec<_>>();
                (name.clone(), items)
            })
            .collect();
        if print_table(&next) == print_table(&table) {
            break;
        }
        table = next;
    }

    let taken = std::mem::take(body);
    *body = Extract(&table).block(taken);
    let names: HashSet<String> = table.into_keys().collect();
    *body = drop_bindings(std::mem::take(body), &names);
    true
}

/// The `const t = [<pure>]` bindings that could be read through.
fn collect_aggregates(body: &[Stmt], facts: &LocalFacts, out: &mut HashMap<String, Vec<Expr>>) {
    for s in body {
        if let Stmt::Var {
            kind: VarKind::Const,
            name,
            init: Some(Expr::Array(items)),
        } = s
        {
            let single = facts.declared(name) == 1
                && !facts.is_assigned(name)
                && facts.read_where_bound(name);
            // Everything the array holds has to be free to move to a use, and
            // everything *not* moved has to be free to drop.
            if single && items.iter().all(|e| e.is_pure()) && !items.is_empty() {
                out.insert(name.clone(), items.clone());
            }
        }
        match s {
            Stmt::If { then, else_, .. } => {
                collect_aggregates(then, facts, out);
                collect_aggregates(else_, facts, out);
            }
            Stmt::While { body, .. } => collect_aggregates(body, facts, out),
            Stmt::Switch { cases, .. } => {
                for (_, b) in cases {
                    collect_aggregates(b, facts, out);
                }
            }
            Stmt::Block(b) | Stmt::Func { body: b, .. } => collect_aggregates(b, facts, out),
            _ => {}
        }
    }
}

struct Survey<'a>(&'a mut HashMap<String, AggregateUse>);

impl<'a> Visit<'a> for Survey<'_> {
    fn expr(&mut self, e: &'a Expr) {
        // `t[k]`, the only shape that does not need the array itself.
        if let Expr::Index { obj, index } = e {
            if let (Expr::Ident(name), Expr::Num(F64(i))) = (&**obj, &**index) {
                if let Some(u) = self.0.get_mut(name) {
                    u.record_read(*i as usize);
                    return;
                }
            }
        }
        if let Expr::Ident(name) = e {
            if let Some(u) = self.0.get_mut(name) {
                u.escape();
            }
            return;
        }
        e.visit_children(self);
    }
}

struct Extract<'a>(&'a HashMap<String, Vec<Expr>>);

impl Rewrite for Extract<'_> {
    fn stmt(&mut self, s: Stmt) -> Stmt {
        match s {
            // The declarations themselves are left alone; `drop_bindings` removes
            // them, and rewriting an aggregate into itself is not the point.
            Stmt::Var {
                kind: VarKind::Const,
                ref name,
                ..
            } if self.0.contains_key(name) => s,
            other => other.map_children(self),
        }
    }

    fn expr(&mut self, e: Expr) -> Expr {
        if let Expr::Index { obj, index } = &e {
            if let (Expr::Ident(name), Expr::Num(F64(i))) = (&**obj, &**index) {
                if let Some(items) = self.0.get(name) {
                    return items
                        .get(*i as usize)
                        .or_ice(
                            "the table keeps only aggregates whose every read is a slot they have",
                        )
                        .clone();
                }
            }
        }
        match e {
            Expr::Assign { target, value } => Expr::Assign {
                target,
                value: rewrite_boxed(value, |e| self.expr(e)),
            },
            other => simplified(other.map_children(self)),
        }
    }
}

/// How many times the local passes may run over one body.
///
/// The bound matters for more than termination: `two_checkouts_of_one_tree_build_identical_bytes`
/// compares bytes, so the number of rounds has to be a property of the input
/// rather than of anything that varies between runs.
const CLEANUP_ROUNDS: usize = 4;
const RELEASE_CLEANUP_ROUNDS: usize = 8;

/// Runs folding and local cleanup over one top-level function's body, to a
/// fixed point.
fn clean_function(
    name: String,
    params: Vec<String>,
    mut body: Vec<Stmt>,
    is_async: bool,
    table: &HashMap<String, Vec<Expr>>,
    rounds: usize,
) -> Stmt {
    // Folding what it already folded changes nothing, so after a round that
    // ended in the substitution only the statements it touched are folded.
    let mut touched: Option<Vec<bool>> = None;
    for _ in 0..rounds {
        if crate::profile::counts_work() {
            let mut nodes = CountNodes(0);
            body.iter().for_each(|s| nodes.stmt(s));
            crate::profile::work(crate::profile::Work::JsCleanupNodes, nodes.0);
        }
        body = match touched.take() {
            Some(touched) => Fold(table).touched(body, &touched),
            None => Fold(table).block(body),
        };
        match clean_body(&mut body, table) {
            Cleaned::Nothing => break,
            Cleaned::Changed => {}
            Cleaned::Substituted(t) => touched = Some(t),
        }
    }
    // Last, so the chains it looks for have already been folded and their
    // discriminants have already settled. Flatten redundant `else` branches
    // after `switches` so `if / else if` chains still become O(1) `switch`
    // jump tables first.
    Stmt::Func {
        name,
        params,
        body: flatten_exiting_else(switches(body)),
        is_async,
    }
}

/// Drops `else` wrappers after a `then` branch that always exits (when `else_`
/// has no direct `const`/`let` bindings that could collide with siblings).
/// Runs after `switches()` so `if / else if` chains still lower to `switch`.
fn flatten_exiting_else(body: Vec<Stmt>) -> Vec<Stmt> {
    let mut out = Vec::with_capacity(body.len());
    for s in body {
        match s {
            Stmt::If { cond, then, else_ } => {
                let then = flatten_exiting_else(then);
                let else_ = flatten_exiting_else(else_);
                if !else_.is_empty()
                    && always_exits(&then)
                    && !else_.iter().any(|st| matches!(st, Stmt::Var { .. }))
                {
                    out.push(Stmt::If {
                        cond,
                        then,
                        else_: Vec::new(),
                    });
                    out.extend(else_);
                } else {
                    out.push(Stmt::If { cond, then, else_ });
                }
            }
            Stmt::While { cond, body } => out.push(Stmt::While {
                cond,
                body: flatten_exiting_else(body),
            }),
            Stmt::Block(b) => out.push(Stmt::Block(flatten_exiting_else(b))),
            Stmt::Func {
                name,
                params,
                body,
                is_async,
            } => out.push(Stmt::Func {
                name,
                params,
                body: flatten_exiting_else(body),
                is_async,
            }),
            Stmt::Switch { disc, cases } => out.push(Stmt::Switch {
                disc,
                cases: cases
                    .into_iter()
                    .map(|(t, b)| (t, flatten_exiting_else(b)))
                    .collect(),
            }),
            other => out.push(other),
        }
    }
    out
}

/// Counts the statements and expressions it visits.
struct CountNodes(usize);

impl<'a> Visit<'a> for CountNodes {
    fn expr(&mut self, e: &'a Expr) {
        self.0 += 1;
        e.visit_children(self);
    }
    fn stmt(&mut self, s: &'a Stmt) {
        self.0 += 1;
        s.visit_children(self);
    }
}

// -- merging functions that came out the same ---------------------------------

/// Points every reference to a function at the first function with that body.
///
/// Monomorphization produces one instance per `(function, type arguments)`
/// pair, and the code for two instances is frequently the same: nothing about
/// `fold` over a list of integers differs from `fold` over a list of strings
/// once the types are gone. In one conformance artifact 123 of 546 functions
/// had a byte-identical twin.
///
/// The references move to the first function, and the others are dropped,
/// because nothing can name them any more. A name is only ever the *target*
/// of a merge if it is safe to keep, and only ever the *source* if it is safe
/// to lose: a root or a name mentioned in verbatim source (the entry epilogue
/// names its function as text) is neither dropped nor rewritten.
///
/// Twins that differ only in the places their checks name, `placed`, are
/// still one body: it moves to a function that takes each place as a
/// parameter, and each twin becomes a call to it that passes its own places.
///
/// `hashes`, when given, is each function's [`FuncKey`] hash, by position.
fn merge_identical(
    stmts: Vec<Stmt>,
    roots: &[String],
    places: &Places,
    hashes: Option<&[u64]>,
) -> Vec<Stmt> {
    let mut pinned: HashSet<&str> = roots.iter().map(String::as_str).collect();
    raw_idents(&stmts, &mut pinned);

    // Part of the key: two bodies that are the same are the same function only
    // if they suspend the same way. Making a key hashes the whole body, so the
    // keys are made on the workers.
    fn key<'a>(s: &'a Stmt, pinned: &HashSet<&str>, hash: Option<u64>) -> Option<FuncKey<'a>> {
        match s {
            Stmt::Func {
                name,
                params,
                body,
                is_async,
            } if !pinned.contains(name.as_str()) => Some(match hash {
                Some(hash) => FuncKey {
                    hash,
                    params,
                    body,
                    is_async: *is_async,
                },
                None => FuncKey::new(params, body, *is_async),
            }),
            _ => None,
        }
    }
    let keys: Vec<Option<FuncKey<'_>>> = match hashes {
        Some(hashes) => stmts
            .iter()
            .zip(hashes)
            .map(|(s, &hash)| key(s, &pinned, Some(hash)))
            .collect(),
        None if worth_workers(
            stmts
                .iter()
                .filter(|s| matches!(s, Stmt::Func { .. }))
                .count(),
        ) =>
        {
            crate::parallel::map(stmts.len(), |i| {
                stmts.get(i).and_then(|s| key(s, &pinned, None))
            })
        }
        None => stmts.iter().map(|s| key(s, &pinned, None)).collect(),
    };

    // First by emission order wins, so the result does not depend on hash
    // order — build output is compared byte for byte. `winner` is each
    // function's first twin, by position.
    let mut first: HashMap<FuncKey<'_>, usize> = HashMap::default();
    let winner: Vec<Option<usize>> = keys
        .into_iter()
        .enumerate()
        .map(|(i, key)| {
            let key = key?;
            match first.get(&key) {
                Some(&w) => Some(w),
                None => {
                    first.insert(key, i);
                    None
                }
            }
        })
        .collect();
    drop(first);
    drop(pinned);

    // Each function's places: two twins that name the same ones are one
    // function.
    let names: Vec<&str> = stmts
        .iter()
        .map(|s| match s {
            Stmt::Func { name, .. } => name.as_str(),
            _ => "",
        })
        .collect();
    let name_of = |i: usize| names.get(i).copied().unwrap_or_default();
    let places_of = |i: usize| places.of.get(name_of(i)).map_or(&[][..], Vec::as_slice);
    // Which twin each function becomes: itself or an earlier one with the
    // same places. A group whose places differ shares its body, by its first
    // twin.
    let mut shared: HashSet<usize> = HashSet::default();
    let mut kept: HashMap<usize, Vec<usize>> = HashMap::default();
    let same: Vec<Option<usize>> = winner
        .iter()
        .enumerate()
        .map(|(i, w)| {
            let w = (*w)?;
            let keepers = kept.entry(w).or_insert_with(|| vec![w]);
            match keepers.iter().find(|&&j| places_of(j) == places_of(i)) {
                Some(&t) => Some(t),
                None => {
                    keepers.push(i);
                    shared.insert(w);
                    None
                }
            }
        })
        .collect();
    drop(kept);
    let mut alias: HashMap<String, String> = HashMap::default();
    for (i, t) in same.iter().enumerate() {
        let Some(t) = *t else { continue };
        alias.insert(name_of(i).to_string(), name_of(t).to_string());
    }
    drop(names);
    if alias.is_empty() && shared.is_empty() {
        return stmts;
    }

    // The shared body's name for each group with one, by its first twin.
    let mut body_of: HashMap<usize, String> = HashMap::default();
    let mut out = Vec::with_capacity(stmts.len());
    for (i, s) in stmts.into_iter().enumerate() {
        if same.get(i).copied().flatten().is_some() {
            continue;
        }
        let w = winner.get(i).copied().flatten().unwrap_or(i);
        let Stmt::Func {
            name,
            params,
            body,
            is_async,
        } = s
        else {
            out.push(s);
            continue;
        };
        if !shared.contains(&w) {
            out.push(Stmt::Func {
                name,
                params,
                body,
                is_async,
            });
            continue;
        }
        // Each twin passes its own places to the body they share, spelled
        // out, so a later pass doesn't take the twins for one function again.
        let mine = places.of.get(name.as_str()).map_or(&[][..], Vec::as_slice);
        let callee = match body_of.get(&w) {
            Some(callee) => callee.clone(),
            None => {
                let callee = format!("$at${name}");
                let mut all = params.clone();
                all.extend((0..mine.len()).map(place_param));
                out.push(Stmt::Func {
                    name: callee.clone(),
                    params: all,
                    body,
                    is_async,
                });
                body_of.insert(w, callee.clone());
                callee
            }
        };
        let args = params
            .iter()
            .map(Expr::ident)
            .chain(
                mine.iter()
                    .map(|&at| Expr::Str(places.sites.place(at).unwrap_or_default())),
            )
            .collect();
        out.push(Stmt::Func {
            name,
            params,
            body: vec![Stmt::Return(Some(Expr::Call {
                callee: Box::new(Expr::Ident(callee)),
                args,
            }))],
            is_async,
        });
    }
    if !alias.is_empty() {
        rename_idents(&mut out, &mut |name| {
            if let Some(winner) = alias.get(name.as_str()) {
                name.clone_from(winner);
            }
        });
    }
    out
}

/// Runs alpha-equivalence function merging and 2-node mutually recursive SCC
/// merging to a fixed point.
fn merge_identical_deep(mut stmts: Vec<Stmt>, roots: &[String], places: &Places) -> Vec<Stmt> {
    for _ in 0..16 {
        let before = stmts.len();
        stmts = merge_identical_alpha(stmts, roots, places);
        stmts = merge_identical_sccs(stmts, roots, places);
        if stmts.len() == before {
            break;
        }
    }
    stmts
}

/// Owned canonical form of a `Stmt::Func` with parameters, scoped locals,
/// self-calls, and optional SCC peer calls replaced by positional names.
#[derive(Clone, PartialEq, Eq, Hash)]
struct CanonFunc {
    params: usize,
    body: Vec<Stmt>,
    is_async: bool,
}

struct Canonicalizer<'a> {
    self_name: &'a str,
    scc: &'a [(&'a str, usize)],
    scopes: Vec<HashMap<String, String>>,
    next_local: usize,
}

impl<'a> Canonicalizer<'a> {
    fn func(
        name: &'a str,
        params: &[String],
        body: &[Stmt],
        is_async: bool,
        scc: &'a [(&'a str, usize)],
    ) -> CanonFunc {
        let mut param_scope = HashMap::default();
        for (i, p) in params.iter().enumerate() {
            param_scope.insert(p.clone(), format!("$p{i}"));
        }
        let mut c = Canonicalizer {
            self_name: name,
            scc,
            scopes: vec![param_scope],
            next_local: 0,
        };
        let body = c.stmts(body);
        CanonFunc {
            params: params.len(),
            body,
            is_async,
        }
    }

    fn fresh_local(&mut self) -> String {
        let id = self.next_local;
        self.next_local = self.next_local.saturating_add(1);
        format!("$l{id}")
    }

    fn bind(&mut self, orig: &str) -> String {
        let canon = self.fresh_local();
        if let Some(top) = self.scopes.last_mut() {
            top.insert(orig.to_string(), canon.clone());
        }
        canon
    }

    fn lookup(&self, name: &str) -> String {
        for scope in self.scopes.iter().rev() {
            if let Some(mapped) = scope.get(name) {
                return mapped.clone();
            }
        }
        for &(peer, slot) in self.scc {
            if peer == name {
                return format!("$scc{slot}");
            }
        }
        if name == self.self_name {
            return String::from("$self");
        }
        name.to_string()
    }

    fn scoped_stmts(&mut self, stmts: &[Stmt]) -> Vec<Stmt> {
        self.scopes.push(HashMap::default());
        let out = self.stmts(stmts);
        self.scopes.pop();
        out
    }

    fn stmts(&mut self, stmts: &[Stmt]) -> Vec<Stmt> {
        stmts.iter().map(|s| self.stmt(s)).collect()
    }

    fn stmt(&mut self, s: &Stmt) -> Stmt {
        match s {
            Stmt::Var { kind, name, init } => {
                let init = init.as_ref().map(|e| self.expr(e));
                let canon = self.bind(name);
                Stmt::Var {
                    kind: *kind,
                    name: canon,
                    init,
                }
            }
            Stmt::Func {
                name,
                params,
                body,
                is_async,
            } => {
                let canon = self.bind(name);
                self.scopes.push(HashMap::default());
                let params = params.iter().map(|p| self.bind(p)).collect();
                let body = self.stmts(body);
                self.scopes.pop();
                Stmt::Func {
                    name: canon,
                    params,
                    body,
                    is_async: *is_async,
                }
            }
            Stmt::Return(e) => Stmt::Return(e.as_ref().map(|x| self.expr(x))),
            Stmt::If { cond, then, else_ } => Stmt::If {
                cond: self.expr(cond),
                then: self.scoped_stmts(then),
                else_: self.scoped_stmts(else_),
            },
            Stmt::While { cond, body } => Stmt::While {
                cond: self.expr(cond),
                body: self.scoped_stmts(body),
            },
            Stmt::Switch { disc, cases } => {
                let disc = self.expr(disc);
                self.scopes.push(HashMap::default());
                let cases = cases
                    .iter()
                    .map(|(l, b)| (l.as_ref().map(|x| self.expr(x)), self.stmts(b)))
                    .collect();
                self.scopes.pop();
                Stmt::Switch { disc, cases }
            }
            Stmt::Expr(e) => Stmt::Expr(self.expr(e)),
            Stmt::Throw(e) => Stmt::Throw(self.expr(e)),
            Stmt::Break => Stmt::Break,
            Stmt::Continue => Stmt::Continue,
            Stmt::Block(b) => Stmt::Block(self.scoped_stmts(b)),
            Stmt::ExportDefault(e) => Stmt::ExportDefault(self.expr(e)),
            Stmt::Raw(r) => Stmt::Raw(r.clone()),
            Stmt::RawDecl(d) => Stmt::RawDecl(d),
        }
    }

    fn expr(&mut self, e: &Expr) -> Expr {
        match e {
            Expr::Ident(n) => Expr::Ident(self.lookup(n)),
            Expr::Num(n) => Expr::Num(*n),
            Expr::BigInt(s) => Expr::BigInt(s.clone()),
            Expr::Str(s) => Expr::Str(s.clone()),
            Expr::Bool(b) => Expr::Bool(*b),
            Expr::Null => Expr::Null,
            Expr::Undefined => Expr::Undefined,
            Expr::Array(xs) => Expr::Array(xs.iter().map(|x| self.expr(x)).collect()),
            Expr::Object(fs) => {
                Expr::Object(fs.iter().map(|(k, v)| (k.clone(), self.expr(v))).collect())
            }
            Expr::Member { obj, prop } => Expr::Member {
                obj: Box::new(self.expr(obj)),
                prop: prop.clone(),
            },
            Expr::Index { obj, index } => Expr::Index {
                obj: Box::new(self.expr(obj)),
                index: Box::new(self.expr(index)),
            },
            Expr::Call { callee, args } => Expr::Call {
                callee: Box::new(self.expr(callee)),
                args: args.iter().map(|a| self.expr(a)).collect(),
            },
            Expr::Unary { op, operand } => Expr::Unary {
                op: *op,
                operand: Box::new(self.expr(operand)),
            },
            Expr::Binary { op, lhs, rhs } => Expr::Binary {
                op: *op,
                lhs: Box::new(self.expr(lhs)),
                rhs: Box::new(self.expr(rhs)),
            },
            Expr::Cond { test, cons, alt } => Expr::Cond {
                test: Box::new(self.expr(test)),
                cons: Box::new(self.expr(cons)),
                alt: Box::new(self.expr(alt)),
            },
            Expr::Assign { target, value } => Expr::Assign {
                target: Box::new(self.expr(target)),
                value: Box::new(self.expr(value)),
            },
            Expr::Arrow {
                params,
                body,
                is_async,
            } => {
                self.scopes.push(HashMap::default());
                let params = params.iter().map(|p| self.bind(p)).collect();
                let body = Box::new(self.expr(body));
                self.scopes.pop();
                Expr::Arrow {
                    params,
                    body,
                    is_async: *is_async,
                }
            }
            Expr::ArrowBlock {
                params,
                body,
                is_async,
            } => {
                self.scopes.push(HashMap::default());
                let params = params.iter().map(|p| self.bind(p)).collect();
                let body = self.stmts(body);
                self.scopes.pop();
                Expr::ArrowBlock {
                    params,
                    body,
                    is_async: *is_async,
                }
            }
            Expr::Await(x) => Expr::Await(Box::new(self.expr(x))),
            Expr::Spread(x) => Expr::Spread(Box::new(self.expr(x))),
            Expr::Seq(xs) => Expr::Seq(xs.iter().map(|x| self.expr(x)).collect()),
        }
    }
}

/// Merges alpha-equivalent (and self-recursively equivalent) top-level
/// functions, preserving distinct abort `places` via `$at$name` wrappers.
fn merge_identical_alpha(stmts: Vec<Stmt>, roots: &[String], places: &Places) -> Vec<Stmt> {
    let mut pinned: HashSet<&str> = roots.iter().map(String::as_str).collect();
    raw_idents(&stmts, &mut pinned);

    let key = |s: &Stmt| -> Option<CanonFunc> {
        match s {
            Stmt::Func {
                name,
                params,
                body,
                is_async,
            } if !pinned.contains(name.as_str()) => {
                Some(Canonicalizer::func(name, params, body, *is_async, &[]))
            }
            _ => None,
        }
    };
    let n_funcs = stmts
        .iter()
        .filter(|s| matches!(s, Stmt::Func { .. }))
        .count();
    let keys: Vec<Option<CanonFunc>> = if worth_workers(n_funcs) {
        crate::parallel::map(stmts.len(), |i| stmts.get(i).and_then(key))
    } else {
        stmts.iter().map(key).collect()
    };

    let mut first: HashMap<CanonFunc, usize> = HashMap::default();
    let winner: Vec<Option<usize>> = keys
        .into_iter()
        .enumerate()
        .map(|(i, k)| {
            let k = k?;
            match first.get(&k) {
                Some(&w) => Some(w),
                None => {
                    first.insert(k, i);
                    None
                }
            }
        })
        .collect();
    drop(first);
    drop(pinned);

    let names: Vec<&str> = stmts
        .iter()
        .map(|s| match s {
            Stmt::Func { name, .. } => name.as_str(),
            _ => "",
        })
        .collect();
    let name_of = |i: usize| names.get(i).copied().unwrap_or_default();
    let places_of = |i: usize| places.of.get(name_of(i)).map_or(&[][..], Vec::as_slice);

    let mut shared: HashSet<usize> = HashSet::default();
    let mut kept: HashMap<usize, Vec<usize>> = HashMap::default();
    let same: Vec<Option<usize>> = winner
        .iter()
        .enumerate()
        .map(|(i, w)| {
            let w = (*w)?;
            let keepers = kept.entry(w).or_insert_with(|| vec![w]);
            match keepers.iter().find(|&&j| places_of(j) == places_of(i)) {
                Some(&t) => Some(t),
                None => {
                    keepers.push(i);
                    shared.insert(w);
                    None
                }
            }
        })
        .collect();
    drop(kept);
    let mut alias: HashMap<String, String> = HashMap::default();
    for (i, t) in same.iter().enumerate() {
        let Some(t) = *t else { continue };
        alias.insert(name_of(i).to_string(), name_of(t).to_string());
    }
    drop(names);
    if alias.is_empty() && shared.is_empty() {
        return stmts;
    }

    let mut body_of: HashMap<usize, String> = HashMap::default();
    let mut out = Vec::with_capacity(stmts.len());
    for (i, s) in stmts.into_iter().enumerate() {
        if same.get(i).copied().flatten().is_some() {
            continue;
        }
        let w = winner.get(i).copied().flatten().unwrap_or(i);
        let Stmt::Func {
            name,
            params,
            body,
            is_async,
        } = s
        else {
            out.push(s);
            continue;
        };
        if !shared.contains(&w) {
            out.push(Stmt::Func {
                name,
                params,
                body,
                is_async,
            });
            continue;
        }
        let mine = places.of.get(name.as_str()).map_or(&[][..], Vec::as_slice);
        let callee = match body_of.get(&w) {
            Some(callee) => callee.clone(),
            None => {
                let callee = format!("$at${name}");
                let mut all = params.clone();
                all.extend((0..mine.len()).map(place_param));
                out.push(Stmt::Func {
                    name: callee.clone(),
                    params: all,
                    body,
                    is_async,
                });
                body_of.insert(w, callee.clone());
                callee
            }
        };
        let args = params
            .iter()
            .map(Expr::ident)
            .chain(
                mine.iter()
                    .map(|&at| Expr::Str(places.sites.place(at).unwrap_or_default())),
            )
            .collect();
        out.push(Stmt::Func {
            name,
            params,
            body: vec![Stmt::Return(Some(Expr::Call {
                callee: Box::new(Expr::Ident(callee)),
                args,
            }))],
            is_async,
        });
    }
    if !alias.is_empty() {
        rename_idents(&mut out, &mut |name| {
            if let Some(winner) = alias.get(name.as_str()) {
                name.clone_from(winner);
            }
        });
    }
    out
}

/// Merges isomorphic 2-node mutually recursive function pairs (common in
/// monomorphized tree/map split-insert helpers).
fn merge_identical_sccs(stmts: Vec<Stmt>, roots: &[String], places: &Places) -> Vec<Stmt> {
    let mut pinned: HashSet<&str> = roots.iter().map(String::as_str).collect();
    raw_idents(&stmts, &mut pinned);

    let mut fn_index: HashMap<&str, usize> = HashMap::default();
    let mut fn_stmts: Vec<usize> = Vec::new();
    for (idx, s) in stmts.iter().enumerate() {
        if let Stmt::Func { name, .. } = s {
            if !pinned.contains(name.as_str()) {
                fn_index.insert(name.as_str(), fn_stmts.len());
                fn_stmts.push(idx);
            }
        }
    }
    if fn_stmts.len() < 4 {
        return stmts;
    }

    // Build adjacency list over non-pinned functions.
    let mut adj: Vec<Vec<usize>> = Vec::with_capacity(fn_stmts.len());
    for &stmt_idx in &fn_stmts {
        let mut refs = HashSet::default();
        if let Some(s) = stmts.get(stmt_idx) {
            collect_idents_in(s, &mut refs);
        }
        let mut edges: Vec<usize> = refs
            .into_iter()
            .filter_map(|n| fn_index.get(n).copied())
            .collect();
        edges.sort_unstable();
        edges.dedup();
        adj.push(edges);
    }

    // Iterative Tarjan SCC to avoid deep recursion on large graphs.
    let n = fn_stmts.len();
    let mut index_counter = 0usize;
    let mut indices = vec![usize::MAX; n];
    let mut lowlink = vec![0usize; n];
    let mut on_stack = vec![false; n];
    let mut stack: Vec<usize> = Vec::new();
    let mut sccs: Vec<Vec<usize>> = Vec::new();

    for start in 0..n {
        if indices.get(start).copied().unwrap_or(0) != usize::MAX {
            continue;
        }
        let mut call_stack: Vec<(usize, usize)> = vec![(start, 0)];
        while let Some((v, ei)) = call_stack.pop() {
            if ei == 0 {
                if let Some(slot) = indices.get_mut(v) {
                    *slot = index_counter;
                }
                if let Some(slot) = lowlink.get_mut(v) {
                    *slot = index_counter;
                }
                index_counter = index_counter.saturating_add(1);
                stack.push(v);
                if let Some(slot) = on_stack.get_mut(v) {
                    *slot = true;
                }
            }
            let edge_count = adj.get(v).map_or(0, Vec::len);
            if ei < edge_count {
                call_stack.push((v, ei.saturating_add(1)));
                let Some(&w) = adj.get(v).and_then(|e| e.get(ei)) else {
                    continue;
                };
                if indices.get(w).copied().unwrap_or(0) == usize::MAX {
                    call_stack.push((w, 0));
                } else if on_stack.get(w).copied().unwrap_or(false) {
                    let wi = indices.get(w).copied().unwrap_or(0);
                    if let Some(lv) = lowlink.get_mut(v) {
                        if wi < *lv {
                            *lv = wi;
                        }
                    }
                }
            } else {
                if let Some(&(parent, _)) = call_stack.last() {
                    let lv = lowlink.get(v).copied().unwrap_or(0);
                    if let Some(lp) = lowlink.get_mut(parent) {
                        if lv < *lp {
                            *lp = lv;
                        }
                    }
                }
                if lowlink.get(v).copied() == indices.get(v).copied() {
                    let mut comp = Vec::new();
                    while let Some(w) = stack.pop() {
                        if let Some(slot) = on_stack.get_mut(w) {
                            *slot = false;
                        }
                        comp.push(w);
                        if w == v {
                            break;
                        }
                    }
                    if comp.len() == 2 {
                        comp.sort_unstable();
                        sccs.push(comp);
                    }
                }
            }
        }
    }

    if sccs.len() < 2 {
        return stmts;
    }

    // Sort SCCs by declaration order for deterministic winner selection.
    sccs.sort_unstable();

    let fn_parts = |fn_i: usize| -> Option<(&str, &[String], &[Stmt], bool)> {
        let &stmt_idx = fn_stmts.get(fn_i)?;
        match stmts.get(stmt_idx)? {
            Stmt::Func {
                name,
                params,
                body,
                is_async,
            } => Some((name.as_str(), params.as_slice(), body.as_slice(), *is_async)),
            _ => None,
        }
    };

    let mut seen: HashMap<(CanonFunc, CanonFunc), (usize, usize)> = HashMap::default();
    let mut drop_stmt: HashSet<usize> = HashSet::default();
    let mut alias: HashMap<String, String> = HashMap::default();

    for comp in sccs {
        let [a, b] = comp.as_slice() else { continue };
        let (Some((na, pa, ba, aa)), Some((nb, pb, bb, ab))) = (fn_parts(*a), fn_parts(*b)) else {
            continue;
        };
        let scc_ab = [(na, 0), (nb, 1)];
        let key_ab = (
            Canonicalizer::func(na, pa, ba, aa, &scc_ab),
            Canonicalizer::func(nb, pb, bb, ab, &scc_ab),
        );
        let scc_ba = [(nb, 0), (na, 1)];
        let key_ba = (
            Canonicalizer::func(nb, pb, bb, ab, &scc_ba),
            Canonicalizer::func(na, pa, ba, aa, &scc_ba),
        );

        let matched = if let Some(&(wa, wb)) = seen.get(&key_ab) {
            Some(((wa, wb), (*a, *b)))
        } else if let Some(&(wa, wb)) = seen.get(&key_ba) {
            Some(((wa, wb), (*b, *a)))
        } else {
            seen.insert(key_ab, (*a, *b));
            None
        };

        if let Some(((wa, wb), (la, lb))) = matched {
            let (Some((wna, _, _, _)), Some((wnb, _, _, _))) = (fn_parts(wa), fn_parts(wb)) else {
                continue;
            };
            let (Some((lna, _, _, _)), Some((lnb, _, _, _))) = (fn_parts(la), fn_parts(lb)) else {
                continue;
            };
            let pa_w = places.of.get(wna).map_or(&[][..], Vec::as_slice);
            let pb_w = places.of.get(wnb).map_or(&[][..], Vec::as_slice);
            let pa_l = places.of.get(lna).map_or(&[][..], Vec::as_slice);
            let pb_l = places.of.get(lnb).map_or(&[][..], Vec::as_slice);
            if pa_w == pa_l && pb_w == pb_l {
                alias.insert(lna.to_string(), wna.to_string());
                alias.insert(lnb.to_string(), wnb.to_string());
                if let Some(&si) = fn_stmts.get(la) {
                    drop_stmt.insert(si);
                }
                if let Some(&si) = fn_stmts.get(lb) {
                    drop_stmt.insert(si);
                }
            }
        }
    }

    if drop_stmt.is_empty() {
        return stmts;
    }

    let mut out: Vec<Stmt> = stmts
        .into_iter()
        .enumerate()
        .filter_map(|(i, s)| (!drop_stmt.contains(&i)).then_some(s))
        .collect();
    rename_idents(&mut out, &mut |name| {
        if let Some(winner) = alias.get(name.as_str()) {
            name.clone_from(winner);
        }
    });
    out
}

/// Where each function's checks were written, for their aborts to name, by
/// the function's name. Its `k`th check passes the place parameter `$at{k}`,
/// which names `of[name][k]`: a function that shares its body with a twin
/// passes its own on.
#[derive(Default)]
pub struct Places {
    pub of: HashMap<String, Vec<crate::diagnostics::Span>>,
    pub sites: crate::compiler::middle::monomorphize::AbortSites,
}

/// The `k`th place parameter.
pub fn place_param(k: usize) -> String {
    format!("$at{k}")
}

/// Spells out each place parameter as the place it names, in each function
/// [`Places`] lists. A body shared between twins keeps its parameters.
pub fn lower_places(stmts: &mut [Stmt], places: &Places) {
    if places.of.is_empty() {
        return;
    }
    for s in stmts {
        let Stmt::Func { name, body, .. } = s else {
            continue;
        };
        let Some(list) = places.of.get(name.as_str()) else {
            continue;
        };
        each_expr_mut(body, &mut |e| {
            let at = match e {
                Expr::Ident(name) => name
                    .strip_prefix("$at")
                    .and_then(|k| k.parse::<usize>().ok())
                    .and_then(|k| list.get(k))
                    .and_then(|&at| places.sites.place(at)),
                _ => None,
            };
            if let Some(at) = at {
                *e = Expr::Str(at);
            }
        });
    }
}

/// Passes every expression in these statements to `f`, each before its
/// children, changing the tree where it stands.
fn each_expr_mut(stmts: &mut [Stmt], f: &mut dyn FnMut(&mut Expr)) {
    for s in stmts {
        match s {
            Stmt::Var { init: e, .. } | Stmt::Return(e) => {
                if let Some(e) = e {
                    each_expr_in(e, f);
                }
            }
            Stmt::Func { body, .. } | Stmt::Block(body) => each_expr_mut(body, f),
            Stmt::If { cond, then, else_ } => {
                each_expr_in(cond, f);
                each_expr_mut(then, f);
                each_expr_mut(else_, f);
            }
            Stmt::While { cond, body } => {
                each_expr_in(cond, f);
                each_expr_mut(body, f);
            }
            Stmt::Switch { disc, cases } => {
                each_expr_in(disc, f);
                for (label, body) in cases {
                    if let Some(label) = label {
                        each_expr_in(label, f);
                    }
                    each_expr_mut(body, f);
                }
            }
            Stmt::Expr(e) | Stmt::Throw(e) | Stmt::ExportDefault(e) => each_expr_in(e, f),
            Stmt::Break | Stmt::Continue | Stmt::Raw(_) | Stmt::RawDecl(_) => {}
        }
    }
}

/// [`each_expr_mut`] for one expression.
fn each_expr_in(e: &mut Expr, f: &mut dyn FnMut(&mut Expr)) {
    f(e);
    match e {
        Expr::Array(xs) | Expr::Seq(xs) => xs.iter_mut().for_each(|x| each_expr_in(x, f)),
        Expr::Object(fields) => fields.iter_mut().for_each(|(_, x)| each_expr_in(x, f)),
        Expr::Member { obj: x, .. }
        | Expr::Unary { operand: x, .. }
        | Expr::Arrow { body: x, .. }
        | Expr::Await(x)
        | Expr::Spread(x) => each_expr_in(x, f),
        Expr::Index { obj: a, index: b }
        | Expr::Binary { lhs: a, rhs: b, .. }
        | Expr::Assign {
            target: a,
            value: b,
        } => {
            each_expr_in(a, f);
            each_expr_in(b, f);
        }
        Expr::Call { callee, args } => {
            each_expr_in(callee, f);
            args.iter_mut().for_each(|a| each_expr_in(a, f));
        }
        Expr::Cond { test, cons, alt } => {
            each_expr_in(test, f);
            each_expr_in(cons, f);
            each_expr_in(alt, f);
        }
        Expr::ArrowBlock { body, .. } => each_expr_mut(body, f),
        Expr::Num(_)
        | Expr::BigInt(_)
        | Expr::Str(_)
        | Expr::Bool(_)
        | Expr::Null
        | Expr::Undefined
        | Expr::Ident(_) => {}
    }
}

/// A function, minus its name, as a table key.
///
/// The key used to be the function printed, which cloned the body to print it
/// and allocated the text. Two functions are the same here when their trees
/// are, which implies they print the same: every number is compared by its
/// bits, so `0` and `-0` stay apart, and every `NaN` is one value, as it is
/// once printed.
///
/// The hash is taken once, when the key is made, because it walks the whole
/// body.
struct FuncKey<'a> {
    hash: u64,
    params: &'a [String],
    body: &'a [Stmt],
    is_async: bool,
}

impl<'a> FuncKey<'a> {
    fn new(params: &'a [String], body: &'a [Stmt], is_async: bool) -> FuncKey<'a> {
        use std::hash::{Hash as _, Hasher as _};
        let mut h = crate::hash::FxHasher::default();
        (params, body, is_async).hash(&mut h);
        FuncKey {
            hash: h.finish(),
            params,
            body,
            is_async,
        }
    }
}

impl std::hash::Hash for FuncKey<'_> {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        h.write_u64(self.hash);
    }
}

impl PartialEq for FuncKey<'_> {
    fn eq(&self, other: &Self) -> bool {
        (self.params, self.body, self.is_async) == (other.params, other.body, other.is_async)
    }
}

impl Eq for FuncKey<'_> {}

// -- dead code elimination ---------------------------------------------------

/// Drops top-level declarations nothing reachable from `roots` names. Since
/// the backend emits one top-level function per reachable instance, this is
/// what removes the parts of `core/*` a program does not use.
pub fn eliminate_dead(stmts: Vec<Stmt>, roots: &[String]) -> Vec<Stmt> {
    let (keep, read) = reachable(&stmts, roots);
    crate::profile::work(crate::profile::Work::JsDeadCodeNames, read);
    stmts
        .into_iter()
        .zip(keep)
        .filter_map(|(s, keep)| keep.then_some(s))
        .collect()
}

/// Which statements [`eliminate_dead`] keeps, by position. A declaration is
/// kept when something reachable names it, and only the last one of a name.
///
/// Names resolve to the position of their last declaration up front, so the
/// walk marks positions rather than names, and only a declaration found live
/// has its own references read: a dead body is never walked. Also says how
/// many identifiers it read.
fn reachable(stmts: &[Stmt], roots: &[String]) -> (Vec<bool>, usize) {
    let mut declared: HashMap<&str, usize> = HashMap::default();
    for (i, s) in stmts.iter().enumerate() {
        if let Some(name) = declared_name(s) {
            declared.insert(name, i);
        }
    }
    let mut refs = Refs {
        declared: &declared,
        found: Vec::new(),
        read: 0,
    };
    for root in roots {
        refs.name(root);
    }
    let mut dependents: HashMap<usize, Vec<usize>> = HashMap::default();
    let mut keep: Vec<bool> = Vec::with_capacity(stmts.len());
    // Anything a non-declaration statement mentions is a root too: those run
    // for their effect and are never dropped — except a `$Di.push(...)`
    // descriptor initializer, which is live only when `$Di` itself is reached.
    for (i, s) in stmts.iter().enumerate() {
        if is_declaration(s) {
            keep.push(false);
        } else if let Some(&decl_idx) = dependent_push_target(s).and_then(|t| declared.get(t)) {
            dependents.entry(decl_idx).or_default().push(i);
            keep.push(false);
        } else {
            refs.stmt(s);
            keep.push(true);
        }
    }
    while let Some(i) = refs.found.pop() {
        match keep.get_mut(i) {
            Some(live) if !*live => *live = true,
            _ => continue,
        }
        match stmts.get(i) {
            Some(Stmt::Func { body, .. }) => body.iter().for_each(|st| refs.stmt(st)),
            Some(Stmt::Var { init: Some(e), .. }) => refs.expr(e),
            Some(Stmt::RawDecl(decl)) => decl.idents().for_each(|n| refs.name(n)),
            _ => {}
        }
        if let Some(deps) = dependents.get(&i) {
            for &dep in deps {
                if let Some(live) = keep.get_mut(dep) {
                    if !*live {
                        *live = true;
                        if let Some(st) = stmts.get(dep) {
                            refs.stmt(st);
                        }
                    }
                }
            }
        }
    }
    (keep, refs.read)
}

/// The descriptor name `$Di` when `s` is a top-level `$Di.push(...)`
/// initializer, which is dead whenever `$Di` itself is unreachable.
fn dependent_push_target(s: &Stmt) -> Option<&str> {
    let Stmt::Expr(Expr::Call { callee, .. }) = s else {
        return None;
    };
    let Expr::Member { obj, prop } = callee.as_ref() else {
        return None;
    };
    if prop != "push" {
        return None;
    }
    let Expr::Ident(name) = obj.as_ref() else {
        return None;
    };
    name.starts_with("$D").then_some(name.as_str())
}

/// The name a top-level declaration binds.
fn declared_name(s: &Stmt) -> Option<&str> {
    match s {
        Stmt::Func { name, .. } | Stmt::Var { name, .. } => Some(name),
        Stmt::RawDecl(decl) => Some(decl.name),
        _ => None,
    }
}

/// Pushes the position of the declaration each identifier names, for
/// [`reachable`]. A parameter never shadows a top-level name: every one of
/// those holds a `$`, and `generate::local_name` keeps no `$`.
struct Refs<'s, 'a> {
    declared: &'s HashMap<&'a str, usize>,
    /// Positions found and not yet walked.
    found: Vec<usize>,
    /// Identifiers read, for the profile.
    read: usize,
}

impl Refs<'_, '_> {
    fn name(&mut self, name: &str) {
        self.read += 1;
        if let Some(&i) = self.declared.get(name) {
            self.found.push(i);
        }
    }
}

impl<'a> Visit<'a> for Refs<'_, '_> {
    fn expr(&mut self, e: &'a Expr) {
        match e {
            Expr::Ident(name) => self.name(name),
            _ => e.visit_children(self),
        }
    }

    fn stmt(&mut self, s: &'a Stmt) {
        match s {
            Stmt::Raw(src) => raw_ident_runs(src).for_each(|(_, n)| self.name(n)),
            Stmt::RawDecl(decl) => decl.idents().for_each(|n| self.name(n)),
            _ => s.visit_children(self),
        }
    }
}

/// Every identifier a statement mentions.
///
/// The emitter asks this of a chunk's statements, to find the names the chunk
/// uses and the artifact declares — which is exactly the set the two files have
/// to agree on. It is the same walk [`eliminate_dead`] does, exported rather
/// than copied, so a node this misses is a node that suite would miss too.
pub fn collect_idents_in<'a>(s: &'a Stmt, out: &mut HashSet<&'a str>) {
    Idents(out).stmt(s);
}

/// Passes every identifier these statements read to `f`, which may respell
/// it. The tree is changed where it stands: nothing is rebuilt, and nothing
/// else about it is touched.
pub(crate) fn rename_idents(stmts: &mut [Stmt], f: &mut dyn FnMut(&mut String)) {
    for s in stmts {
        match s {
            Stmt::Var { init: e, .. } | Stmt::Return(e) => {
                if let Some(e) = e {
                    rename_idents_in_expr(e, f);
                }
            }
            Stmt::Func { body, .. } | Stmt::Block(body) => rename_idents(body, f),
            Stmt::If { cond, then, else_ } => {
                rename_idents_in_expr(cond, f);
                rename_idents(then, f);
                rename_idents(else_, f);
            }
            Stmt::While { cond, body } => {
                rename_idents_in_expr(cond, f);
                rename_idents(body, f);
            }
            Stmt::Switch { disc, cases } => {
                rename_idents_in_expr(disc, f);
                for (label, body) in cases {
                    if let Some(label) = label {
                        rename_idents_in_expr(label, f);
                    }
                    rename_idents(body, f);
                }
            }
            Stmt::Expr(e) | Stmt::Throw(e) | Stmt::ExportDefault(e) => rename_idents_in_expr(e, f),
            Stmt::Break | Stmt::Continue | Stmt::Raw(_) | Stmt::RawDecl(_) => {}
        }
    }
}

/// [`rename_idents`], for one expression.
pub(crate) fn rename_idents_in_expr(e: &mut Expr, f: &mut dyn FnMut(&mut String)) {
    match e {
        Expr::Ident(name) => f(name),
        Expr::Array(xs) | Expr::Seq(xs) => xs.iter_mut().for_each(|x| rename_idents_in_expr(x, f)),
        Expr::Object(fields) => fields
            .iter_mut()
            .for_each(|(_, x)| rename_idents_in_expr(x, f)),
        Expr::Member { obj: x, .. }
        | Expr::Unary { operand: x, .. }
        | Expr::Arrow { body: x, .. }
        | Expr::Await(x)
        | Expr::Spread(x) => rename_idents_in_expr(x, f),
        Expr::Index { obj: a, index: b }
        | Expr::Binary { lhs: a, rhs: b, .. }
        | Expr::Assign {
            target: a,
            value: b,
        } => {
            rename_idents_in_expr(a, f);
            rename_idents_in_expr(b, f);
        }
        Expr::Call { callee, args } => {
            rename_idents_in_expr(callee, f);
            args.iter_mut().for_each(|a| rename_idents_in_expr(a, f));
        }
        Expr::Cond { test, cons, alt } => {
            rename_idents_in_expr(test, f);
            rename_idents_in_expr(cons, f);
            rename_idents_in_expr(alt, f);
        }
        Expr::ArrowBlock { body, .. } => rename_idents(body, f),
        Expr::Num(_)
        | Expr::BigInt(_)
        | Expr::Str(_)
        | Expr::Bool(_)
        | Expr::Null
        | Expr::Undefined => {}
    }
}

/// Borrows each name from the tree rather than copying it, so a set of them
/// costs the table and nothing else.
struct Idents<'s, 'a>(&'s mut HashSet<&'a str>);

impl<'a> Visit<'a> for Idents<'_, 'a> {
    fn expr(&mut self, e: &'a Expr) {
        match e {
            Expr::Ident(name) => {
                self.0.insert(name);
            }
            _ => e.visit_children(self),
        }
    }

    fn stmt(&mut self, s: &'a Stmt) {
        match s {
            Stmt::Raw(src) => collect_idents_raw(src, self.0),
            Stmt::RawDecl(decl) => self.0.extend(decl.idents()),
            _ => s.visit_children(self),
        }
    }
}

/// Verbatim source is text, not a tree, so its cross-references are found by
/// scanning for identifier-shaped runs rather than by parsing.
fn collect_idents_raw<'a>(src: &'a str, out: &mut HashSet<&'a str>) {
    out.extend(raw_ident_runs(src).map(|(_, ident)| ident));
}

/// Every identifier-shaped run in `src`, with the byte offset it starts at.
fn raw_ident_runs(src: &str) -> impl Iterator<Item = (usize, &str)> {
    // Bytes, not chars: every identifier byte is ASCII, and no byte of a
    // multi-byte char is, so each run starts and ends on a char boundary.
    let bytes = src.as_bytes();
    let mut at = 0;
    std::iter::from_fn(move || {
        let rest = bytes.get(at..)?;
        // An identifier doesn't start with a digit, so `1em` reads as `em`:
        // a run begins at the first byte that can begin one.
        let start = at + rest.iter().position(|b| ident_byte(*b) == IDENT_START)?;
        let run = bytes.get(start..).unwrap_or_default();
        let len = run
            .iter()
            .position(|b| ident_byte(*b) == 0)
            .unwrap_or(run.len());
        at = start + len;
        src.get(start..at).map(|ident| (start, ident))
    })
}

/// The identifiers every piece of verbatim source in `stmts` mentions — the
/// names out of reach of any pass that rewrites the tree.
fn raw_idents<'a>(stmts: &'a [Stmt], out: &mut HashSet<&'a str>) {
    for s in stmts {
        match s {
            Stmt::Raw(src) => collect_idents_raw(src, out),
            Stmt::RawDecl(decl) => out.extend(decl.idents()),
            _ => {}
        }
    }
}

// -- mangling ----------------------------------------------------------------

/// Short names, in the order a base-54 counter produces them.
#[expect(
    clippy::indexing_slicing,
    reason = "each index is a remainder by the length of the very table being indexed"
)]
fn short_name(mut n: usize) -> String {
    const FIRST: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ_$";
    const REST: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ_$0123456789";
    let mut out = String::new();
    out.push(FIRST[n % FIRST.len()] as char);
    n /= FIRST.len();
    while n > 0 {
        n -= 1;
        out.push(REST[n % REST.len()] as char);
        n /= REST.len();
    }
    out
}

const RESERVED: &[&str] = &[
    "do",
    "if",
    "in",
    "for",
    "let",
    "new",
    "try",
    "var",
    "case",
    "else",
    "enum",
    "eval",
    "null",
    "this",
    "true",
    "void",
    "with",
    "await",
    "break",
    "catch",
    "class",
    "const",
    "false",
    "super",
    "throw",
    "while",
    "yield",
    "delete",
    "export",
    "import",
    "return",
    "switch",
    "typeof",
    "default",
    "extends",
    "finally",
    "continue",
    "function",
    "instanceof",
    "of",
];

/// Renames every declaration the program owns. Top-level names are mangled
/// globally by descending reference frequency; `RawDecl` runtime helpers are
/// mangled safely without colliding with runtime-internal locals; and each
/// function's parameters and locals are mangled against only the globals
/// actually referenced inside that function.
fn mangle_program(mut stmts: Vec<Stmt>, roots: &[String]) -> Vec<Stmt> {
    // Hoist `void 0` to `const $void = void 0;` when it appears at least 4
    // times, so every `void 0` becomes a 1-char identifier once mangled.
    let mut undef_count = 0usize;
    for s in &stmts {
        count_undefined_stmt(s, &mut undef_count);
    }
    if undef_count >= 4 {
        for s in &mut stmts {
            each_expr_mut(std::slice::from_mut(s), &mut |e| {
                if matches!(e, Expr::Undefined) {
                    *e = Expr::Ident(String::from("$void"));
                }
            });
        }
        stmts.insert(
            0,
            Stmt::Var {
                kind: VarKind::Const,
                name: String::from("$void"),
                init: Some(Expr::Undefined),
            },
        );
    }

    // Names the host, chunks, or any `Stmt::Raw` glue (top-level or nested,
    // such as `$host.flush();` inside `$buri$program`) reach by string must
    // not be renamed.
    let mut untouchable: HashSet<String> = roots.iter().cloned().collect();
    struct RawUntouchable<'a>(&'a mut HashSet<String>);
    impl<'a> Visit<'a> for RawUntouchable<'_> {
        fn stmt(&mut self, s: &'a Stmt) {
            match s {
                Stmt::Raw(src) => {
                    for (_, _, ident) in scan_js_idents(src) {
                        self.0.insert(ident.to_string());
                    }
                }
                Stmt::RawDecl(_) => {}
                _ => s.visit_children(self),
            }
        }
    }
    for s in &stmts {
        RawUntouchable(&mut untouchable).stmt(s);
    }
    for s in &stmts {
        if let Stmt::RawDecl(decl) = s {
            if is_pinned_runtime_name(decl.name) {
                untouchable.insert(decl.name.to_string());
            }
        }
    }

    // Scan `RawDecl`s with a lexical JS scanner:
    // - Non-`$` identifiers inside `RawDecl`s (params, locals, JS built-ins)
    //   go into `raw_blocked` so no `RawDecl`-referenced global gets a short
    //   name that could be shadowed by a `RawDecl` local.
    // - `$`-prefixed identifiers inside `RawDecl`s are marked `raw_touched`
    //   and counted toward global reference frequencies.
    let mut raw_blocked: HashSet<String> = HashSet::default();
    let mut raw_touched: HashSet<String> = HashSet::default();
    let mut ref_counts: HashMap<String, usize> = HashMap::default();

    for s in &stmts {
        if let Stmt::RawDecl(decl) = s {
            raw_touched.insert(decl.name.to_string());
            for (_, _, ident) in scan_js_idents(decl.src) {
                if ident.starts_with('$') {
                    raw_touched.insert(ident.to_string());
                    *ref_counts.entry(ident.to_string()).or_insert(0) += 1;
                } else {
                    raw_blocked.insert(ident.to_string());
                }
            }
        }
    }

    // Count AST identifier references across all non-raw statements.
    struct RefCounter<'a>(&'a mut HashMap<String, usize>);
    impl<'a> Visit<'a> for RefCounter<'_> {
        fn expr(&mut self, e: &'a Expr) {
            match e {
                Expr::Ident(name) => {
                    *self.0.entry(name.clone()).or_insert(0) += 1;
                }
                _ => e.visit_children(self),
            }
        }
        fn stmt(&mut self, s: &'a Stmt) {
            if !matches!(s, Stmt::Raw(_) | Stmt::RawDecl(_)) {
                s.visit_children(self);
            }
        }
    }
    for s in &stmts {
        RefCounter(&mut ref_counts).stmt(s);
    }

    // Collect all manglable top-level declarations (AST + non-pinned RawDecls)
    // and sort by descending reference frequency, tie-broken by AST order.
    let mut globals_list: Vec<(usize, usize, String, bool)> = Vec::new();
    let mut seen_decl: HashSet<String> = HashSet::default();
    for (order, s) in stmts.iter().enumerate() {
        let name: &str = match s {
            Stmt::Func { name, .. } | Stmt::Var { name, .. } => name.as_str(),
            Stmt::RawDecl(decl) => decl.name,
            _ => continue,
        };
        if untouchable.contains(name) || !seen_decl.insert(name.to_string()) {
            continue;
        }
        let count = ref_counts.get(name).copied().unwrap_or(0);
        let touched_by_raw = raw_touched.contains(name);
        globals_list.push((count, order, name.to_string(), touched_by_raw));
    }
    globals_list.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    let mut map: HashMap<String, String> = HashMap::default();
    let mut used_short: HashSet<String> = HashSet::default();
    let mut normal_counter = 0usize;
    let mut raw_counter = 0usize;
    for (_, _, g, touched_by_raw) in globals_list {
        let candidate = if touched_by_raw {
            loop {
                let c = short_name(raw_counter);
                raw_counter = raw_counter.saturating_add(1);
                if RESERVED.contains(&c.as_str())
                    || untouchable.contains(c.as_str())
                    || raw_blocked.contains(c.as_str())
                    || used_short.contains(c.as_str())
                {
                    continue;
                }
                break c;
            }
        } else {
            loop {
                let c = short_name(normal_counter);
                normal_counter = normal_counter.saturating_add(1);
                if RESERVED.contains(&c.as_str())
                    || untouchable.contains(c.as_str())
                    || used_short.contains(c.as_str())
                {
                    continue;
                }
                break c;
            }
        };
        used_short.insert(candidate.clone());
        map.insert(g, candidate);
    }

    each_statement(stmts, |s| match s {
        Stmt::RawDecl(decl) => match rewrite_raw_js(decl.src, &map) {
            Some(rewritten) => Stmt::Raw(rewritten),
            None => Stmt::RawDecl(decl),
        },
        other => {
            let blocked = blocked_shorts_for_stmt(&other, &map, &untouchable);
            let scope = Scope::global(&map, &blocked);
            Rename { scope: &scope }.stmt(other)
        }
    })
}

fn is_pinned_runtime_name(name: &str) -> bool {
    name.starts_with("$host_HostClock_")
        || matches!(
            name,
            "$ui_sheet"
                | "$tree_declare_hook"
                | "$tree_mount_hook"
                | "$buri$program"
                | "$buri$ui"
                | "$buri$host"
        )
}

fn count_undefined_stmt(s: &Stmt, out: &mut usize) {
    struct Undef<'a>(&'a mut usize);
    impl<'a> Visit<'a> for Undef<'_> {
        fn expr(&mut self, e: &'a Expr) {
            if matches!(e, Expr::Undefined) {
                *self.0 = self.0.saturating_add(1);
            } else {
                e.visit_children(self);
            }
        }
        fn stmt(&mut self, s: &'a Stmt) {
            if !matches!(s, Stmt::Raw(_) | Stmt::RawDecl(_)) {
                s.visit_children(self);
            }
        }
    }
    Undef(out).stmt(s);
}

/// Short names of globals referenced inside `s`, so locals in `s` avoid only
/// the globals `s` actually uses.
fn blocked_shorts_for_stmt(
    s: &Stmt,
    map: &HashMap<String, String>,
    untouchable: &HashSet<String>,
) -> HashSet<String> {
    let mut idents = HashSet::default();
    collect_idents_in(s, &mut idents);
    let mut blocked = HashSet::default();
    for id in idents {
        if let Some(short) = map.get(id) {
            blocked.insert(short.clone());
        } else if untouchable.contains(id) {
            blocked.insert(id.to_string());
        }
    }
    blocked
}

/// Lexical JS identifier scanner that skips `//` and `/* */` comments, string
/// literals, `/regex/flags` literals, template literal raw text (descending
/// into `${...}` expressions), `.prop` member accesses, and `{ key: }` keys.
fn scan_js_idents(src: &str) -> Vec<(usize, usize, &str)> {
    let mut out = Vec::new();
    scan_js_range(src, 0, src.len(), &mut out);
    out
}

fn scan_js_range<'a>(
    src: &'a str,
    start: usize,
    end: usize,
    out: &mut Vec<(usize, usize, &'a str)>,
) {
    let b = src.as_bytes();
    let mut i = start;
    let mut last_sig: u8 = 0;
    let mut last_word: Option<&str> = None;
    while i < end {
        let Some(&c) = b.get(i) else { break };
        match c {
            b' ' | b'\t' | b'\r' | b'\n' => {
                i = i.saturating_add(1);
            }
            b'/' if b.get(i.saturating_add(1)) == Some(&b'/') => {
                i = i.saturating_add(2);
                while i < end && b.get(i) != Some(&b'\n') {
                    i = i.saturating_add(1);
                }
            }
            b'/' if b.get(i.saturating_add(1)) == Some(&b'*') => {
                i = i.saturating_add(2);
                while i < end {
                    if b.get(i) == Some(&b'*') && b.get(i.saturating_add(1)) == Some(&b'/') {
                        i = i.saturating_add(2);
                        break;
                    }
                    i = i.saturating_add(1);
                }
            }
            b'/' if is_regex_prev(last_sig, last_word) => {
                i = i.saturating_add(1);
                let mut in_class = false;
                let mut esc = false;
                while i < end {
                    let Some(&ch) = b.get(i) else { break };
                    i = i.saturating_add(1);
                    if esc {
                        esc = false;
                        continue;
                    }
                    match ch {
                        b'\\' => esc = true,
                        b'[' => in_class = true,
                        b']' => in_class = false,
                        b'/' if !in_class => {
                            while i < end && b.get(i).is_some_and(u8::is_ascii_alphabetic) {
                                i = i.saturating_add(1);
                            }
                            break;
                        }
                        b'\n' => break,
                        _ => {}
                    }
                }
                last_sig = b')';
                last_word = None;
            }
            b'"' | b'\'' => {
                let quote = c;
                i = i.saturating_add(1);
                let mut esc = false;
                while i < end {
                    let Some(&ch) = b.get(i) else { break };
                    i = i.saturating_add(1);
                    if !esc && ch == quote {
                        break;
                    }
                    esc = !esc && ch == b'\\';
                }
                last_sig = b')';
                last_word = None;
            }
            b'`' => {
                i = scan_js_template(src, i, end, out);
                last_sig = b')';
                last_word = None;
            }
            _ if ident_byte(c) == IDENT_START => {
                let tok_start = i;
                i = i.saturating_add(1);
                while i < end && b.get(i).is_some_and(|&ch| ident_byte(ch) != 0) {
                    i = i.saturating_add(1);
                }
                let ident = src.get(tok_start..i).unwrap_or_default();
                let mut look = i;
                while look < end
                    && b.get(look)
                        .is_some_and(|&ch| matches!(ch, b' ' | b'\t' | b'\r' | b'\n'))
                {
                    look = look.saturating_add(1);
                }
                let next_sig = b.get(look).copied().unwrap_or(0);
                let is_member = last_sig == b'.';
                let is_obj_key = matches!(last_sig, b'{' | b',') && next_sig == b':';
                if !is_member && !is_obj_key {
                    out.push((tok_start, i, ident));
                }
                last_sig = c;
                last_word = Some(ident);
            }
            _ => {
                last_sig = c;
                last_word = None;
                i = i.saturating_add(1);
            }
        }
    }
}

fn scan_js_template<'a>(
    src: &'a str,
    start: usize,
    end: usize,
    out: &mut Vec<(usize, usize, &'a str)>,
) -> usize {
    let b = src.as_bytes();
    let mut i = start.saturating_add(1);
    let mut esc = false;
    while i < end {
        let Some(&c) = b.get(i) else { break };
        if esc {
            esc = false;
            i = i.saturating_add(1);
            continue;
        }
        match c {
            b'\\' => {
                esc = true;
                i = i.saturating_add(1);
            }
            b'`' => return i.saturating_add(1),
            b'$' if b.get(i.saturating_add(1)) == Some(&b'{') => {
                let expr_start = i.saturating_add(2);
                i = expr_start;
                let mut depth = 1usize;
                while i < end && depth > 0 {
                    let Some(&ch) = b.get(i) else { break };
                    match ch {
                        b'"' | b'\'' => {
                            let q = ch;
                            i = i.saturating_add(1);
                            let mut s_esc = false;
                            while i < end {
                                let Some(&sc) = b.get(i) else { break };
                                i = i.saturating_add(1);
                                if !s_esc && sc == q {
                                    break;
                                }
                                s_esc = !s_esc && sc == b'\\';
                            }
                        }
                        b'`' => {
                            i = scan_js_template(src, i, end, out);
                        }
                        b'/' if b.get(i.saturating_add(1)) == Some(&b'/') => {
                            while i < end && b.get(i) != Some(&b'\n') {
                                i = i.saturating_add(1);
                            }
                        }
                        b'/' if b.get(i.saturating_add(1)) == Some(&b'*') => {
                            i = i.saturating_add(2);
                            while i < end {
                                if b.get(i) == Some(&b'*')
                                    && b.get(i.saturating_add(1)) == Some(&b'/')
                                {
                                    i = i.saturating_add(2);
                                    break;
                                }
                                i = i.saturating_add(1);
                            }
                        }
                        b'{' => {
                            depth = depth.saturating_add(1);
                            i = i.saturating_add(1);
                        }
                        b'}' => {
                            depth = depth.saturating_sub(1);
                            if depth == 0 {
                                scan_js_range(src, expr_start, i, out);
                            }
                            i = i.saturating_add(1);
                        }
                        _ => i = i.saturating_add(1),
                    }
                }
            }
            _ => i = i.saturating_add(1),
        }
    }
    end
}

fn is_regex_prev(last_sig: u8, last_word: Option<&str>) -> bool {
    if last_sig == 0 {
        return true;
    }
    if matches!(
        last_sig,
        b'(' | b','
            | b'='
            | b':'
            | b'['
            | b'!'
            | b'&'
            | b'|'
            | b'?'
            | b'{'
            | b'}'
            | b';'
            | b'^'
            | b'~'
            | b'+'
            | b'-'
            | b'*'
            | b'%'
            | b'<'
            | b'>'
    ) {
        return true;
    }
    matches!(
        last_word,
        Some(
            "return"
                | "throw"
                | "case"
                | "in"
                | "of"
                | "typeof"
                | "void"
                | "delete"
                | "await"
                | "yield"
                | "else"
                | "do"
                | "new"
        )
    )
}

/// Rewrites `$`-prefixed global references in a `RawDecl` source string using
/// `map`. Returns `None` if no token changed.
fn rewrite_raw_js(src: &str, map: &HashMap<String, String>) -> Option<String> {
    let mut edits: Vec<(usize, usize, &str)> = Vec::new();
    for (start, end, ident) in scan_js_idents(src) {
        if ident.starts_with('$') {
            if let Some(short) = map.get(ident) {
                edits.push((start, end, short.as_str()));
            }
        }
    }
    if edits.is_empty() {
        return None;
    }
    edits.sort_unstable_by_key(|(start, _, _)| *start);
    let mut out = String::with_capacity(src.len());
    let mut cursor = 0usize;
    for (start, end, short) in edits {
        if start < cursor {
            continue;
        }
        out.push_str(src.get(cursor..start).unwrap_or_default());
        out.push_str(short);
        cursor = end;
    }
    out.push_str(src.get(cursor..).unwrap_or_default());
    Some(out)
}

/// The names in scope while one body is renamed.
struct Scope<'a> {
    globals: &'a HashMap<String, String>,
    /// Short names of globals actually referenced in this top-level statement.
    blocked: &'a HashSet<String>,
    locals: HashMap<String, String>,
    /// The short names this scope's locals hold.
    local_names: HashSet<String>,
}

impl<'a> Scope<'a> {
    fn global(globals: &'a HashMap<String, String>, blocked: &'a HashSet<String>) -> Scope<'a> {
        Scope {
            globals,
            blocked,
            locals: HashMap::default(),
            local_names: HashSet::default(),
        }
    }

    /// A nested scope: everything this one binds, and whatever it binds itself
    /// stays inside it.
    fn nested(&self) -> Scope<'a> {
        Scope {
            globals: self.globals,
            blocked: self.blocked,
            locals: self.locals.clone(),
            local_names: self.local_names.clone(),
        }
    }

    fn get(&self, name: &str) -> Option<&String> {
        self.locals.get(name).or_else(|| self.globals.get(name))
    }

    fn bind(&mut self, original: &str, short: String) {
        self.local_names.insert(short.clone());
        self.locals.insert(original.to_string(), short);
    }
}

/// Renames the names one scope can see, opening a fresh scope at each function
/// and arrow.
struct Rename<'r, 'a> {
    scope: &'r Scope<'a>,
}

impl<'a> Rename<'_, 'a> {
    /// A function or arrow's own scope, with its parameters bound in it.
    fn params(&mut self, params: Vec<String>) -> (Vec<String>, Scope<'a>, Counter) {
        let mut local = self.scope.nested();
        let mut counter = Counter::default();
        let params = params
            .into_iter()
            .map(|p| fresh_local(&p, &mut local, &mut counter))
            .collect();
        (params, local, counter)
    }

    fn name(&self, name: String) -> String {
        self.scope.get(&name).cloned().unwrap_or(name)
    }
}

impl Rewrite for Rename<'_, '_> {
    fn stmt(&mut self, s: Stmt) -> Stmt {
        match s {
            Stmt::Var { kind, name, init } => Stmt::Var {
                kind,
                name: self.name(name),
                init: init.map(|e| self.expr(e)),
            },
            // Parameters and locals get their own short names, reused across
            // functions because each is a fresh scope.
            Stmt::Func {
                name,
                params,
                body,
                is_async,
            } => {
                let name = self.name(name);
                let (params, mut local, mut counter) = self.params(params);
                let body = rename_scope(body, &mut local, &mut counter);
                Stmt::Func {
                    name,
                    params,
                    body,
                    is_async,
                }
            }
            other => other.map_children(self),
        }
    }

    fn expr(&mut self, e: Expr) -> Expr {
        match e {
            Expr::Ident(name) => Expr::Ident(self.name(name)),
            Expr::Arrow {
                params,
                body,
                is_async,
            } => {
                let (params, local, _) = self.params(params);
                let body = Rename { scope: &local }.expr(*body);
                Expr::Arrow {
                    params,
                    body: Box::new(body),
                    is_async,
                }
            }
            Expr::ArrowBlock {
                params,
                body,
                is_async,
            } => {
                let (params, mut local, mut counter) = self.params(params);
                let body = rename_scope(body, &mut local, &mut counter);
                Expr::ArrowBlock {
                    params,
                    body,
                    is_async,
                }
            }
            Expr::Await(x) => Expr::awaited(self.expr(*x)),
            other => other.map_children(self),
        }
    }
}

/// How far along the short-name counter a scope's search has reached.
#[derive(Default, Clone)]
struct Counter(usize);

/// A local's short name, avoiding only reserved words, globals referenced in
/// this top-level statement, and outer locals already in scope.
fn fresh_local(original: &str, scope: &mut Scope, counter: &mut Counter) -> String {
    let candidate = loop {
        let candidate = short_name(counter.0);
        counter.0 = counter.0.saturating_add(1);
        if RESERVED.contains(&candidate.as_str())
            || scope.blocked.contains(&candidate)
            || scope.local_names.contains(&candidate)
        {
            continue;
        }
        break candidate;
    };
    scope.bind(original, candidate.clone());
    candidate
}

fn rename_scope(body: Vec<Stmt>, scope: &mut Scope, counter: &mut Counter) -> Vec<Stmt> {
    let mut out = Vec::new();
    for s in body {
        match s {
            Stmt::Var { kind, name, init } => {
                let init = init.map(|e| Rename { scope }.expr(e));
                let renamed = fresh_local(&name, scope, counter);
                out.push(Stmt::Var {
                    kind,
                    name: renamed,
                    init,
                });
            }
            Stmt::If { cond, then, else_ } => {
                let cond = Rename { scope }.expr(cond);
                let then = rename_scope(then, &mut scope.nested(), &mut counter.clone());
                let else_ = rename_scope(else_, &mut scope.nested(), &mut counter.clone());
                out.push(Stmt::If { cond, then, else_ });
            }
            Stmt::While { cond, body } => {
                let cond = Rename { scope }.expr(cond);
                let body = rename_scope(body, &mut scope.nested(), &mut counter.clone());
                out.push(Stmt::While { cond, body });
            }
            Stmt::Block(b) => {
                out.push(Stmt::Block(rename_scope(
                    b,
                    &mut scope.nested(),
                    &mut counter.clone(),
                )));
            }
            Stmt::Switch { disc, cases } => {
                let disc = Rename { scope }.expr(disc);
                let cases = cases
                    .into_iter()
                    .map(|(t, b)| {
                        (
                            t.map(|x| Rename { scope }.expr(x)),
                            rename_scope(b, &mut scope.nested(), &mut counter.clone()),
                        )
                    })
                    .collect();
                out.push(Stmt::Switch { disc, cases });
            }
            other => out.push(Rename { scope }.stmt(other)),
        }
    }
    out
}

/// Whether these statements hold an `await` of their own.
///
/// "Of their own" is the whole of it: a nested function or arrow carries its
/// own `async`, and an `await` inside one says nothing about the body this is
/// asked about. Used to decide whether a lambda is printed `async`, which is
/// the one function this backend emits that `middle::rc` has no row for.
pub fn has_await(stmts: &[Stmt]) -> bool {
    struct Finds(bool);
    impl<'a> Visit<'a> for Finds {
        fn expr(&mut self, e: &'a Expr) {
            match e {
                _ if self.0 => {}
                Expr::Await(_) => self.0 = true,
                // A nested function body is not this one.
                Expr::Arrow { .. } | Expr::ArrowBlock { .. } => {}
                _ => e.visit_children(self),
            }
        }
        fn stmt(&mut self, s: &'a Stmt) {
            match s {
                // Same reason as the arrow above.
                _ if self.0 => {}
                Stmt::Func { .. } => {}
                _ => s.visit_children(self),
            }
        }
    }
    let mut finds = Finds(false);
    stmts.iter().for_each(|s| finds.stmt(s));
    finds.0
}

/// Whether an `await` sits anywhere it is a syntax error: in `stmts`, the body
/// of a function printed `async` exactly when `is_async`, or in a function or
/// arrow nested in it that is not printed `async`. Unlike [`has_await`] it
/// descends into nested ones, each under its own `async`.
pub fn awaits_outside_async(stmts: &[Stmt], is_async: bool) -> bool {
    struct Stray {
        is_async: bool,
        found: bool,
    }
    impl Stray {
        fn nested(&mut self, is_async: bool, visit: impl FnOnce(&mut Self)) {
            let outer = std::mem::replace(&mut self.is_async, is_async);
            visit(self);
            self.is_async = outer;
        }
    }
    impl<'a> Visit<'a> for Stray {
        fn expr(&mut self, e: &'a Expr) {
            match e {
                Expr::Await(_) => {
                    self.found |= !self.is_async;
                    e.visit_children(self)
                }
                Expr::Arrow { body, is_async, .. } => self.nested(*is_async, |v| v.expr(body)),
                Expr::ArrowBlock { body, is_async, .. } => {
                    self.nested(*is_async, |v| body.iter().for_each(|s| v.stmt(s)))
                }
                _ => e.visit_children(self),
            }
        }
        fn stmt(&mut self, s: &'a Stmt) {
            match s {
                Stmt::Func { body, is_async, .. } => {
                    self.nested(*is_async, |v| body.iter().for_each(|s| v.stmt(s)))
                }
                _ => s.visit_children(self),
            }
        }
    }
    let mut stray = Stray {
        is_async,
        found: false,
    };
    stmts.iter().for_each(|s| stray.stmt(s));
    stray.found
}

#[cfg(test)]
mod tests {
    use super::super::runtime_text::{split_declarations, strip};
    use super::*;

    fn p(e: Expr) -> String {
        print(&[Stmt::Expr(e)], false)
    }

    /// A runtime declaration is cut out **whole**, and for an `async function`
    /// that includes the word `async`.
    ///
    /// The emitter hands these out verbatim, so a body cut after its keyword is
    /// an artifact that does not parse — `await` outside an async function —
    /// rather than an artifact that answers wrongly. That is the failure this
    /// pins, and it was a real one: `$host_HostTasks_parallel` is the first
    /// runtime function that awaits, and the first artifact built with it did
    /// not run.
    #[test]
    fn an_async_runtime_declaration_keeps_its_keyword() {
        let src = "\
function $plain(a) { return a; }
async function $waits(xs) {
  return await Promise.all(xs);
}
const $c = 1;
";
        let cut = split_declarations(src);
        let names: Vec<&str> = cut.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, vec!["$plain", "$waits", "$c"]);
        let body = &cut.get(1).expect("the async declaration").1;
        assert!(
            body.trim_start().starts_with("async function $waits"),
            "{body:?}"
        );
        assert!(body.trim_end().ends_with('}'), "{body:?}");
        // And the one before it did not swallow the `async`, which is the other
        // way the scan could have gone wrong.
        assert!(!cut.first().expect("the plain one").1.contains("async"));
    }

    /// The bit counts take a fixed number of steps. `core/map` counts bits twice
    /// a level, and a loop over a `BigInt` bit by bit was 70% of a map program
    /// (#252).
    #[test]
    fn the_runtime_counts_bits_without_a_loop() {
        let cut = split_declarations(crate::compiler::backend::js::runtime_source());
        for name in [
            "$bits_popCount",
            "$bits_leadingZeros",
            "$bits_trailingZeros",
            "$pop32",
            "$ctz32",
        ] {
            let body = &cut
                .iter()
                .find(|(n, _)| n == name)
                .unwrap_or_else(|| panic!("{name} is gone"))
                .1;
            assert!(
                !body.contains("while") && !body.contains("for ("),
                "{name} loops:\n{body}"
            );
        }
    }

    #[test]
    fn precedence_adds_only_the_parentheses_it_needs() {
        // Named operands, not literals: `Expr::bin` folds what it can, and a
        // folded tree has no precedence left to test.
        let e = Expr::bin(
            BinOp::Mul,
            Expr::bin(BinOp::Add, Expr::ident("a"), Expr::ident("b")),
            Expr::ident("c"),
        );
        assert_eq!(p(e), "(a+b)*c;");
        let e = Expr::bin(
            BinOp::Add,
            Expr::ident("a"),
            Expr::bin(BinOp::Mul, Expr::ident("b"), Expr::ident("c")),
        );
        assert_eq!(p(e), "a+b*c;");
    }

    #[test]
    fn subtraction_is_left_associative() {
        let e = Expr::bin(
            BinOp::Sub,
            Expr::ident("a"),
            Expr::bin(BinOp::Sub, Expr::ident("b"), Expr::ident("c")),
        );
        assert_eq!(p(e), "a-(b-c);");
    }

    #[test]
    fn negative_operands_keep_their_space() {
        let e = Expr::bin(
            BinOp::Sub,
            Expr::ident("a"),
            Expr::un(UnOp::Neg, Expr::ident("b")),
        );
        assert_eq!(p(e), "a- -b;");
    }

    /// A negative literal on the right of `-` or `+` needs the same space: `0n--1n`
    /// is the decrement operator and does not parse. `Expr::bin` folds the pairs
    /// it can, so what reaches the printer in this shape is a `BigInt` too wide
    /// to fold — which is where `checkedNegate` at 128 bits actually lands.
    #[test]
    fn a_negative_literal_keeps_its_space() {
        let sub = |lhs, rhs| Expr::Binary {
            op: BinOp::Sub,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
        };
        let wide = "-170141183460469231731687303715884105728";
        assert_eq!(
            p(Expr::bin(
                BinOp::Sub,
                Expr::BigInt("0".into()),
                Expr::BigInt(wide.into())
            )),
            format!("0n- {wide}n;"),
        );
        assert_eq!(
            p(sub(Expr::BigInt("0".into()), Expr::BigInt("-1".into()))),
            "0n- -1n;"
        );
        assert_eq!(
            p(sub(Expr::Num(F64(0.0)), Expr::Num(F64(-128.0)))),
            "0- -128;"
        );
        assert_eq!(
            p(Expr::Binary {
                op: BinOp::Add,
                lhs: Box::new(Expr::ident("a")),
                rhs: Box::new(Expr::BigInt("-1".into())),
            }),
            "a+ -1n;",
        );
        // A positive one needs nothing.
        assert_eq!(
            p(sub(Expr::BigInt("0".into()), Expr::BigInt("1".into()))),
            "0n-1n;"
        );
    }

    #[test]
    fn strings_pick_the_cheaper_quote() {
        let quoted = |s| {
            let mut out = String::new();
            quote(&mut out, s);
            out
        };
        assert_eq!(quoted("it's"), "\"it's\"");
        assert_eq!(quoted("say \"hi\""), "'say \"hi\"'");
    }

    #[test]
    fn numbers_are_short() {
        assert_eq!(number(0.5), ".5");
        assert_eq!(number(-0.25), "-.25");
        assert_eq!(number(1e21), "1e21");
        assert_eq!(number(7.0), "7");
        assert_eq!(number(-123.0), "-123");
        assert_eq!(number(1000.0), "1e3");
        assert_eq!(number(-10.0), "-10");
        assert_eq!(number(999_999_999_999_999.0), "999999999999999");
        assert_eq!(number(1e15), "1e15");
    }

    /// A literal that prints as an operator expression is parenthesised where
    /// a property, an index or a call reads through it.
    #[test]
    fn a_literal_read_through_keeps_its_parentheses() {
        let length = |obj| Expr::member(obj, "length");
        assert_eq!(f(length(Expr::Undefined)), "(void 0).length");
        assert_eq!(
            f(Expr::index(Expr::Undefined, Expr::Num(F64(0.0)))),
            "(void 0)[0]"
        );
        assert_eq!(f(Expr::call(Expr::Undefined, vec![])), "(void 0)()");
        assert_eq!(f(length(Expr::Num(F64(1.0)))), "(1).length");
        assert_eq!(f(length(Expr::Num(F64(-1.5)))), "(-1.5).length");
        assert_eq!(f(length(Expr::BigInt("-1".into()))), "(-1n).length");
        assert_eq!(f(length(Expr::Num(F64(0.5)))), ".5.length");
        assert_eq!(f(length(Expr::BigInt("1".into()))), "1n.length");
        // `1/0` is a division, so dividing by it needs the parentheses too.
        let raw = |op, lhs, rhs| Expr::Binary {
            op,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
        };
        assert_eq!(
            f(raw(BinOp::Div, a(), Expr::Num(F64(f64::INFINITY)))),
            "a/(1/0)"
        );
        assert_eq!(f(raw(BinOp::Sub, a(), Expr::Num(F64(-0.0)))), "a- -0");
        assert_eq!(
            f(Expr::Unary {
                op: UnOp::Neg,
                operand: Box::new(Expr::Num(F64(-1.0)))
            }),
            "- -1"
        );
    }

    /// `void 0!==void 0` is false, so the `&&` it heads goes with it, read
    /// through `void 0` included.
    #[test]
    fn an_absent_value_compared_with_itself_folds() {
        let absent = |op| Expr::bin(op, Expr::Undefined, Expr::Undefined);
        assert_eq!(f(absent(BinOp::StrictEq)), "true");
        let test = Expr::bin(
            BinOp::And,
            absent(BinOp::StrictNe),
            Expr::bin(
                BinOp::StrictEq,
                Expr::member(Expr::Undefined, "length"),
                Expr::Num(F64(0.0)),
            ),
        );
        assert_eq!(
            f(Expr::cond(
                test,
                Expr::Str("a0".into()),
                Expr::Str("a1".into())
            )),
            "'a1'"
        );
        assert_eq!(
            f(Expr::bin(BinOp::StrictEq, Expr::Null, Expr::Null)),
            "true"
        );
        assert_eq!(
            f(Expr::bin(BinOp::StrictEq, Expr::Null, Expr::Undefined)),
            "false"
        );
        assert_eq!(
            f(Expr::bin(
                BinOp::StrictNe,
                Expr::Undefined,
                Expr::Num(F64(0.0))
            )),
            "true"
        );
        // Different literals of one type stay with the folds that know the type.
        assert_eq!(
            f(Expr::bin(
                BinOp::StrictEq,
                Expr::Num(F64(f64::NAN)),
                Expr::Num(F64(f64::NAN))
            )),
            "false"
        );
    }

    #[test]
    fn constant_folding_removes_dead_branches() {
        let s = Stmt::If {
            cond: Expr::bin(BinOp::Lt, Expr::Num(F64(1.0)), Expr::Num(F64(2.0))),
            then: vec![Stmt::Return(Some(Expr::Num(F64(1.0))))],
            else_: vec![Stmt::Return(Some(Expr::Num(F64(2.0))))],
        };
        let out = print(&Fold(&HashMap::default()).block(vec![s]), false);
        assert_eq!(out, "return 1;");
    }

    /// Printing a folded expression, for the peephole cases below.
    fn f(e: Expr) -> String {
        let s = print(&[Stmt::Expr(e)], false);
        s.trim_end_matches(';').to_string()
    }

    fn a() -> Expr {
        Expr::ident("a")
    }
    fn b() -> Expr {
        Expr::ident("b")
    }

    /// `a === b` — a boolean the peepholes are allowed to reason about.
    fn cmp() -> Expr {
        Expr::bin(BinOp::StrictEq, a(), b())
    }

    #[test]
    fn a_negated_equality_flips_its_operator() {
        assert_eq!(f(Expr::un(UnOp::Not, cmp())), "a!==b");
        assert_eq!(f(Expr::un(UnOp::Not, Expr::un(UnOp::Not, cmp()))), "a===b");
    }

    /// `!(a < b)` is not `a >= b`: NaN compares false both ways. The rewrite
    /// exists for equality alone, and this is what says so.
    #[test]
    fn a_negated_relational_operator_is_left_alone() {
        assert_eq!(
            f(Expr::un(UnOp::Not, Expr::bin(BinOp::Lt, a(), b()))),
            "!(a<b)"
        );
    }

    /// `!!e` is `e` for a boolean and `Boolean(e)` for anything else, so the
    /// rewrite has to see that `e` is one.
    #[test]
    fn double_negation_only_collapses_on_a_boolean() {
        let twice = Expr::un(UnOp::Not, Expr::un(UnOp::Not, a()));
        assert_eq!(f(twice), "!!a");
    }

    #[test]
    fn a_boolean_compared_against_a_literal_is_itself() {
        assert_eq!(
            f(Expr::bin(BinOp::StrictEq, cmp(), Expr::Bool(true))),
            "a===b"
        );
        assert_eq!(
            f(Expr::bin(BinOp::StrictEq, cmp(), Expr::Bool(false))),
            "a!==b"
        );
    }

    /// `1 && true` is `true`, not `1`, so the identity needs a boolean.
    #[test]
    fn short_circuit_identities_need_a_boolean() {
        assert_eq!(f(Expr::bin(BinOp::And, cmp(), Expr::Bool(true))), "a===b");
        assert_eq!(f(Expr::bin(BinOp::And, a(), Expr::Bool(true))), "a&&true");
        assert_eq!(f(Expr::bin(BinOp::Or, cmp(), Expr::Bool(false))), "a===b");
    }

    #[test]
    fn a_test_repeated_is_the_test() {
        assert_eq!(f(Expr::bin(BinOp::And, cmp(), cmp())), "a===b");
    }

    /// The shape an or-pattern's alternatives collapse to once each has been
    /// narrowed by the branch it sits under.
    #[test]
    fn one_value_cannot_equal_two_constants() {
        let is1 = Expr::bin(BinOp::StrictEq, a(), Expr::Num(F64(1.0)));
        let is2 = Expr::bin(BinOp::StrictEq, a(), Expr::Num(F64(2.0)));
        assert_eq!(f(Expr::bin(BinOp::And, is1, is2)), "false");
    }

    #[test]
    fn a_conditional_yielding_booleans_is_its_own_test() {
        assert_eq!(
            f(Expr::cond(cmp(), Expr::Bool(true), Expr::Bool(false))),
            "a===b"
        );
        assert_eq!(
            f(Expr::cond(cmp(), Expr::Bool(false), Expr::Bool(true))),
            "a!==b"
        );
    }

    #[test]
    fn a_conditional_with_one_answer_needs_no_test() {
        assert_eq!(f(Expr::cond(cmp(), a(), a())), "a");
    }

    #[test]
    fn a_constant_branch_becomes_a_short_circuit() {
        assert_eq!(
            f(Expr::cond(cmp(), Expr::Bool(true), Expr::ident("x"))),
            "a===b||x"
        );
        assert_eq!(
            f(Expr::cond(cmp(), Expr::ident("x"), Expr::Bool(false))),
            "a===b&&x"
        );
        assert_eq!(
            f(Expr::cond(cmp(), Expr::Bool(false), Expr::ident("x"))),
            "a!==b&&x"
        );
        assert_eq!(
            f(Expr::cond(cmp(), Expr::ident("x"), Expr::Bool(true))),
            "a!==b||x"
        );
    }

    /// `5 ? true : x` is `true`, where `5 || x` is `5`. Without a boolean test
    /// the short circuit is a different program.
    #[test]
    fn a_constant_branch_needs_a_boolean_test() {
        assert_eq!(
            f(Expr::cond(a(), Expr::Bool(true), Expr::ident("x"))),
            "a?true:x"
        );
    }

    #[test]
    fn conditionals_that_share_an_arm_merge_into_one_test() {
        let inner = Expr::cond(Expr::ident("p"), Expr::ident("x"), Expr::ident("y"));
        // `c ? (p ? x : y) : y`  ->  `c && p ? x : y`
        assert_eq!(
            f(Expr::cond(cmp(), inner.clone(), Expr::ident("y"))),
            "a===b&&p?x:y"
        );
        // `c ? x : (p ? x : y)`  ->  `c || p ? x : y`
        assert_eq!(
            f(Expr::cond(cmp(), Expr::ident("x"), inner)),
            "a===b||p?x:y"
        );
    }

    #[test]
    fn two_branches_that_only_return_become_one_expression() {
        let s = Stmt::If {
            cond: cmp(),
            then: vec![Stmt::Return(Some(Expr::Num(F64(1.0))))],
            else_: vec![Stmt::Return(Some(Expr::Num(F64(2.0))))],
        };
        assert_eq!(
            print(&Fold(&HashMap::default()).block(vec![s]), false),
            "return a===b?1:2;"
        );
    }

    /// A chain collapses from the inside out, because folding is bottom-up.
    #[test]
    fn a_chain_of_returning_branches_collapses_entirely() {
        let inner = Stmt::If {
            cond: Expr::bin(BinOp::Gt, a(), Expr::Num(F64(10.0))),
            then: vec![Stmt::Return(Some(Expr::Str("big".into())))],
            else_: vec![Stmt::Return(Some(Expr::Str("small".into())))],
        };
        let outer = Stmt::If {
            cond: Expr::bin(BinOp::Lt, a(), Expr::Num(F64(0.0))),
            then: vec![Stmt::Return(Some(Expr::Str("neg".into())))],
            else_: vec![inner],
        };
        assert_eq!(
            print(&Fold(&HashMap::default()).block(vec![outer]), false),
            "return a<0?'neg':a>10?'big':'small';"
        );
    }

    #[test]
    fn two_branches_assigning_one_target_become_one_assignment() {
        let s = Stmt::If {
            cond: cmp(),
            then: vec![Stmt::Expr(Expr::Assign {
                target: Box::new(Expr::ident("r")),
                value: Box::new(Expr::Num(F64(1.0))),
            })],
            else_: vec![Stmt::Expr(Expr::Assign {
                target: Box::new(Expr::ident("r")),
                value: Box::new(Expr::Num(F64(2.0))),
            })],
        };
        assert_eq!(
            print(&Fold(&HashMap::default()).block(vec![s]), false),
            "r=a===b?1:2;"
        );
    }

    #[test]
    fn dead_code_elimination_keeps_only_what_is_reachable() {
        let stmts = vec![
            Stmt::Func {
                name: "used".into(),
                params: vec![],
                body: vec![],
                is_async: false,
            },
            Stmt::Func {
                name: "unused".into(),
                params: vec![],
                body: vec![],
                is_async: false,
            },
            Stmt::Func {
                name: "main".into(),
                params: vec![],
                body: vec![Stmt::Expr(Expr::call(Expr::ident("used"), vec![]))],
                is_async: false,
            },
        ];
        let kept = eliminate_dead(stmts, &["main".to_string()]);
        let names: Vec<String> = kept
            .iter()
            .filter_map(|s| match s {
                Stmt::Func { name, .. } => Some(name.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(names, vec!["used", "main"]);
    }

    /// A function whose body names `n` others, all declared.
    fn caller(name: &str, n: usize) -> Stmt {
        Stmt::Func {
            name: name.into(),
            params: vec![],
            body: (0..n)
                .map(|i| Stmt::Expr(Expr::call(Expr::ident(format!("leaf{i}")), vec![])))
                .collect(),
            is_async: false,
        }
    }

    #[test]
    fn dead_code_elimination_reads_no_dead_body() {
        let leaves = |n: usize| (0..n).map(|i| caller(&format!("leaf{i}"), 0));
        let program = |dead: usize| -> Vec<Stmt> {
            let mut stmts: Vec<Stmt> = leaves(8).collect();
            stmts.extend((0..dead).map(|i| caller(&format!("dead{i}"), 8)));
            stmts.push(caller("main", 8));
            stmts
        };
        let read = |dead| reachable(&program(dead), &["main".to_string()]).1;
        assert_eq!(read(0), read(100));
    }

    #[test]
    fn dead_code_elimination_keeps_only_the_last_declaration_of_a_name() {
        let stmts = vec![caller("leaf0", 0), caller("leaf0", 0), caller("main", 1)];
        let (keep, _) = reachable(&stmts, &["main".to_string()]);
        assert_eq!(keep, vec![false, true, true]);
    }

    #[test]
    fn mangling_shortens_globals_and_locals() {
        let stmts = vec![Stmt::Func {
            name: "someLongName".into(),
            params: vec!["parameterOne".into()],
            body: vec![Stmt::Return(Some(Expr::ident("parameterOne")))],
            is_async: false,
        }];
        let out = print(&minify(stmts, &[], true, &Places::default()), false);
        assert!(!out.contains("someLongName"), "{out}");
        assert!(!out.contains("parameterOne"), "{out}");
    }

    #[test]
    fn roots_are_never_renamed() {
        let stmts = vec![Stmt::Func {
            name: "main".into(),
            params: vec![],
            body: vec![],
            is_async: false,
        }];
        let out = print(
            &minify(stmts, &["main".to_string()], true, &Places::default()),
            false,
        );
        assert!(out.contains("function main("), "{out}");
    }

    /// `strip` and `split_declarations` read only `//` comments.
    #[test]
    fn the_runtime_writes_no_block_comment() {
        assert!(!crate::compiler::backend::js::runtime_source().contains("/*"));
    }

    #[test]
    fn stripping_keeps_tokens_apart() {
        assert_eq!(strip("let  a  =  1 ;"), "let a=1;");
        assert_eq!(strip("// gone\nx"), "x");
        assert_eq!(strip("return  x"), "return x");
        assert_eq!(strip("f('a  b')"), "f('a  b')");
    }

    #[test]
    fn short_names_are_distinct() {
        let mut seen = HashSet::default();
        for i in 0..2000 {
            assert!(seen.insert(short_name(i)), "collision at {i}");
        }
    }
}

#[cfg(test)]
mod shared_constant_tests {
    use super::*;

    #[test]
    fn a_known_slot_of_a_shared_constant_reads_through() {
        let stmts = vec![
            Stmt::Var {
                kind: VarKind::Const,
                name: "$k0".into(),
                init: Some(Expr::Array(vec![
                    Expr::Num(F64(3.0)),
                    Expr::Str("x".into()),
                ])),
            },
            Stmt::Func {
                name: "f".into(),
                params: vec![],
                body: vec![Stmt::Return(Some(Expr::index(
                    Expr::ident("$k0"),
                    Expr::Num(F64(0.0)),
                )))],
                is_async: false,
            },
        ];
        let table = constant_table(&stmts);
        let out = Fold(&table).block(stmts);
        let printed = print(&out, false);
        assert!(
            printed.contains("return 3;"),
            "did not read through: {printed}"
        );
    }
}
