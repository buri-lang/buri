//! The flattened parse tree: everything below the declaration level, stored in
//! append-only arrays and addressed by `u32`.
//!
//! An expression used to be a 64-byte enum reached through a `Box`, with a
//! `Vec` for every child list and a `String` for every identifier; a thousand
//! lines of ordinary Buri cost about six thousand `malloc`/`free` pairs to
//! parse and the allocator was more of the profile than the lexer and the
//! parser together. Here a node is twenty-four bytes appended to a `Vec`, a
//! child list is a range into another one, and an identifier is the source
//! under its own span — so the arenas are a fixed handful of allocations per
//! file whatever the file contains.
//!
//! The declaration level keeps its own structs — see `tree.rs` — but the
//! lists inside them live here too: a function's parameters and generics, a
//! struct's fields, an enum's variants, a trait's methods, an import's names,
//! and every doc comment line. A declaration holds a [`List`] or a [`Docs`]
//! where it used to hold a `Vec`.
//!
//! # Three properties the rest of the front end is entitled to rely on
//!
//! * **Post-order.** A production records `nodes.len()` before it parses its
//!   children and pushes itself after, so every child's id is smaller than its
//!   parent's and a subtree is the contiguous range `[id + 1 - subtree, id]`.
//!   `subtree` counts descendants and self.
//! * **Spans are stored, never derived.** Ninety-seven diagnostic goldens and
//!   the whole of the formatter's comment placement are byte-pinned to spans
//!   that come out of expressions like `lhs.span().to(rhs.span())` and out of
//!   the grouping case, where `(e)` has the span of `e` rather than of the
//!   parentheses. Eight bytes a node is the price of making a mistake there
//!   impossible rather than merely unlikely.
//! * **No mutation after parsing.** `parser::Cache` hands the same
//!   `Arc<Module>` to every target that imports the file. The tree grows only
//!   while the parser holds it and is read-only from the moment `parse`
//!   returns, which is why nothing here needs an interior-mutability story and
//!   why ids rather than `&'arena` references are the only workable addressing.
//!
//! # Why the payload is `[u32; 4]`
//!
//! This repository contains no `unsafe` and that is worth keeping, so a
//! `union` is out. An enum payload would re-encode the discriminant `kind`
//! already holds and cost twenty-four bytes for the widest arm. Four words is
//! sixteen bytes, covers every variant without a second indirection — `Binary`
//! needs `lhs`, `rhs` and the operator's span; `StructLit` needs a head, a
//! spread and a field range — and every "which word is which" mistake lands in
//! the one exhaustive `match` that builds a view, where the test suite finds
//! it immediately.

use crate::diagnostics::{FileId, SourceText, Span};
use crate::parsing::lexer::{text_of, Literals};
use crate::parsing::tree::{
    BinOp, Contract, FieldDecl, FnDecl, GenericParam, ImportSpec, Invariant, Param,
    RefinementClause, RefinementClauseKind, TupleField, UnOp, Variant,
};

/// `s`, moved to file `to`.
pub fn refile(s: &mut Span, to: FileId) {
    s.file = to;
}

/// The absent optional id.
///
/// One sentinel rather than an `Option<u32>` per field, because `u32` has no
/// niche and the `Option` would double every payload word it appeared in.
/// [`Tree::opt`] is the only place that decodes it.
pub const NONE: u32 = u32::MAX;

macro_rules! id {
    ($(#[$m:meta])* $name:ident) => {
        $(#[$m])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
        #[repr(transparent)]
        pub struct $name(pub u32);

        impl $name {
            pub fn index(self) -> usize {
                self.0 as usize
            }
        }
    };
}

id!(
    /// An expression.
    ExprId
);
id!(
    /// A pattern.
    PatId
);
id!(BlockId);
id!(StmtId);
id!(ArmId);
id!(
    /// A type expression.
    TypeId
);
id!(CtxBodyId);

/// A span with the file taken out.
///
/// One `Module` is one file, so the `FileId` in every `Span` was the same
/// thirty-two bits repeated once per node. [`Tree::span`] puts it back.
#[derive(Clone, Copy, Default, Debug)]
pub struct Location {
    pub start: u32,
    pub end: u32,
}

impl Location {
    pub fn of(s: Span) -> Location {
        Location {
            start: s.start,
            end: s.end,
        }
    }
}

/// What an expression node is.
///
/// The operator is part of the kind rather than of the payload: `BinOp`'s
/// seventeen values and `UnOp`'s three become twenty discriminants here, which
/// costs nothing — the tag was going to be read anyway — and saves a payload
/// word on the commonest interior node there is. `BinOp` and `UnOp` survive as
/// public enums, and [`ExprView`] hands one back, so the formatter's operator
/// table is untouched.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Kind {
    Int,
    Float,
    Str,
    Char,
    True,
    False,
    Template,
    Ident,
    SelfValue,
    ReturnValue,
    Forall,
    Ctx,
    DotVariant,
    Unit,
    Array,
    Tuple,
    Block,
    If,
    Match,
    ContextExpr,
    Lambda,
    // -- UnOp, one kind each ------------------------------------------------
    Neg,
    Not,
    BitNot,
    // -- BinOp, one kind each, in `BinOp`'s own order -----------------------
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    BitOr,
    BitXor,
    BitAnd,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    // -- postfix and the rest -----------------------------------------------
    Field,
    TupleIndex,
    Call,
    Index,
    Try,
    Generic,
    StructLit,
    /// A region that did not parse. A leaf standing for the text the parser
    /// gave up on, so that what follows is told a mistake was here rather than
    /// handed a hole it cannot tell from an empty construct.
    Error,
}

impl Kind {
    pub fn of_binop(op: BinOp) -> Kind {
        match op {
            BinOp::Or => Kind::Or,
            BinOp::And => Kind::And,
            BinOp::Eq => Kind::Eq,
            BinOp::Ne => Kind::Ne,
            BinOp::Lt => Kind::Lt,
            BinOp::Le => Kind::Le,
            BinOp::Gt => Kind::Gt,
            BinOp::Ge => Kind::Ge,
            BinOp::BitOr => Kind::BitOr,
            BinOp::BitXor => Kind::BitXor,
            BinOp::BitAnd => Kind::BitAnd,
            BinOp::Add => Kind::Add,
            BinOp::Sub => Kind::Sub,
            BinOp::Mul => Kind::Mul,
            BinOp::Div => Kind::Div,
            BinOp::Rem => Kind::Rem,
        }
    }

    fn binop(self) -> Option<BinOp> {
        Some(match self {
            Kind::Or => BinOp::Or,
            Kind::And => BinOp::And,
            Kind::Eq => BinOp::Eq,
            Kind::Ne => BinOp::Ne,
            Kind::Lt => BinOp::Lt,
            Kind::Le => BinOp::Le,
            Kind::Gt => BinOp::Gt,
            Kind::Ge => BinOp::Ge,
            Kind::BitOr => BinOp::BitOr,
            Kind::BitXor => BinOp::BitXor,
            Kind::BitAnd => BinOp::BitAnd,
            Kind::Add => BinOp::Add,
            Kind::Sub => BinOp::Sub,
            Kind::Mul => BinOp::Mul,
            Kind::Div => BinOp::Div,
            Kind::Rem => BinOp::Rem,
            _ => return None,
        })
    }

    pub fn of_unop(op: UnOp) -> Kind {
        match op {
            UnOp::Neg => Kind::Neg,
            UnOp::Not => Kind::Not,
            UnOp::BitNot => Kind::BitNot,
        }
    }

    fn unop(self) -> Option<UnOp> {
        Some(match self {
            Kind::Neg => UnOp::Neg,
            Kind::Not => UnOp::Not,
            Kind::BitNot => UnOp::BitNot,
            _ => return None,
        })
    }

    /// Brace-terminated and self-delimiting: an operand of a binary operator,
    /// but never the head of a postfix chain.
    pub fn is_block_like(self) -> bool {
        matches!(
            self,
            Kind::Block | Kind::If | Kind::Match | Kind::ContextExpr
        )
    }
}

/// What a pattern node is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum PatternKind {
    Wild,
    Bind,
    LitInt,
    LitFloat,
    LitStr,
    LitChar,
    LitTrue,
    LitFalse,
    Path,
    Unit,
    Tuple,
    Array,
    Or,
    /// A pattern that did not parse. The leaf a recovered arm keeps in place
    /// of the pattern nobody could read, so that a `match` with a mistake in
    /// it is a `match` the checker declines to reason about rather than one
    /// whose arms are the arms that happened to parse.
    Error,
}

/// What a type expression is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum TypeKind {
    Named,
    SelfType,
    Unit,
    Tuple,
    Array,
    Fn,
}

/// A range of type ids: a bound list, a tuple variant's payload, a `derive`'s
/// trait list. A declaration holds one of these where it used to hold a
/// `Vec<TypeExpr>`, and [`Tree::type_list`] hands back the slice.
#[derive(Clone, Copy, Default, Debug)]
pub struct TypeList {
    pub start: u32,
    pub len: u32,
}

impl TypeList {
    pub fn is_empty(self) -> bool {
        self.len == 0
    }

    pub fn len(self) -> usize {
        self.len as usize
    }
}

/// A range of one of a declaration's arenas: its parameters, its generics, its
/// fields, its variants, its methods. A declaration holds one of these where
/// it used to hold a `Vec`, and [`Tree::list`] hands back the slice.
///
/// The element type is in the type so that a range can only be read from the
/// arena it was cut from: [`Tree::list`] picks the arena by `T`.
pub struct List<T> {
    pub start: u32,
    pub len: u32,
    of: std::marker::PhantomData<fn() -> T>,
}

impl<T> List<T> {
    pub fn new(start: u32, len: u32) -> List<T> {
        List {
            start,
            len,
            of: std::marker::PhantomData,
        }
    }

    pub fn is_empty(self) -> bool {
        self.len == 0
    }

    pub fn len(self) -> usize {
        self.len as usize
    }
}

// By hand, because a derive would ask `T` to be `Copy` and `Debug` too.
impl<T> Clone for List<T> {
    fn clone(&self) -> List<T> {
        *self
    }
}

impl<T> Copy for List<T> {}

impl<T> Default for List<T> {
    fn default() -> List<T> {
        List::new(0, 0)
    }
}

impl<T> std::fmt::Debug for List<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}+{}", self.start, self.len)
    }
}

/// A run of doc comment lines, as a range of [`Tree::doc_lines`]' arena. A
/// line is the source under its location — the text after `///` or `//!`,
/// less one leading space and any trailing blanks — so documenting a
/// declaration costs eight bytes and no allocation.
#[derive(Clone, Copy, Default, Debug)]
pub struct Docs {
    pub start: u32,
    pub len: u32,
}

impl Docs {
    pub fn is_empty(self) -> bool {
        self.len == 0
    }
}

/// One type node.
///
/// A type has no `subtree` count: nothing skips a type subtree by arithmetic,
/// and a type is reached from a declaration field or from a child range rather
/// than by scanning the arena. It carries its own span instead, because unlike
/// an expression a type is not read span-first.
#[derive(Clone, Copy, Debug)]
pub struct TypeData {
    pub kind: TypeKind,
    pub payload: [u32; 4],
    pub span: Location,
}

/// One node of either arena.
///
/// The width is measured and pinned. A variant that needs a fifth payload word
/// is a compile error here rather than eight silent bytes per node everywhere,
/// which is the same discipline `tree.rs`'s assertion on `Item` keeps over the
/// declaration level.
#[derive(Clone, Copy, Debug)]
pub struct Node {
    pub kind: Kind,
    /// Descendants plus self, within this arena. A subtree is the contiguous
    /// range `[id + 1 - subtree, id]`, so skipping one is arithmetic.
    ///
    /// Exact on well-formed input. After a syntax error it is conservative:
    /// see [`Tree::rewind`], which the four `Bail` catch sites use to make it
    /// exact there too.
    pub subtree: u32,
    pub payload: [u32; 4],
}

#[derive(Clone, Copy, Debug)]
pub struct PNode {
    pub kind: PatternKind,
    pub subtree: u32,
    pub payload: [u32; 4],
}

/// What an id a tree never minted reads as, in each arena: a `()`, a `_` and
/// a `()` type, each with no children and no span. One rule, read by the
/// views and by [`Tree::kind`] and [`Tree::pkind`] alike, so that every
/// accessor of a tree is total and agrees with every other.
const MISSING_NODE: Node = Node {
    kind: Kind::Unit,
    subtree: 1,
    payload: [0; 4],
};
const MISSING_PNODE: PNode = PNode {
    kind: PatternKind::Wild,
    subtree: 1,
    payload: [0; 4],
};
const MISSING_TYPE: TypeData = TypeData {
    kind: TypeKind::Unit,
    payload: [0; 4],
    span: Location { start: 0, end: 0 },
};
/// What a path's name reads as where the path has none, which the parser
/// never builds: an empty identifier.
const MISSING_NAME: Location = Location { start: 0, end: 0 };

const _: () = assert!(std::mem::size_of::<Node>() == 24);
const _: () = assert!(std::mem::size_of::<PNode>() == 24);
const _: () = assert!(std::mem::size_of::<TypeData>() == 28);
const _: () = assert!(std::mem::size_of::<TypeList>() == 8);
const _: () = assert!(std::mem::size_of::<List<Location>>() == 8);
const _: () = assert!(std::mem::size_of::<Docs>() == 8);
const _: () = assert!(std::mem::size_of::<Location>() == 8);

// ---------------------------------------------------------------------------
// Satellite records
// ---------------------------------------------------------------------------

/// A block: a range of statements and an optional tail expression.
#[derive(Clone, Copy, Debug)]
pub struct BlockData {
    pub stmts_start: u32,
    pub stmts_len: u32,
    pub tail: u32,
    pub span: Location,
    /// The closing `}` was never written, so where this block ends is the
    /// parser's guess. Everything it read is text the mistake moved, which is
    /// why the checker draws nothing from it — see `Infer::check_block`.
    pub broken: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum StmtKind {
    Let,
    Expr,
}

/// A statement. The owned `Stmt` is a hundred and seventy-six bytes — the
/// widest type in the front end — because it inlines a `Pattern` and an
/// `Expr`; this is twenty-four, and it is the largest single reduction the
/// front end has taken.
#[derive(Clone, Copy, Debug)]
pub struct StmtData {
    pub kind: StmtKind,
    /// The `let ctx = ...` form, which takes no pattern and no annotation.
    pub is_ctx: bool,
    pub pattern: u32,
    pub ty: u32,
    pub value: u32,
    pub span: Location,
}

#[derive(Clone, Copy, Debug)]
pub struct ArmData {
    pub pattern: u32,
    pub guard: u32,
    pub body: u32,
    pub span: Location,
}

/// A struct-literal field. `value` is [`NONE`] for the shorthand form.
#[derive(Clone, Copy, Debug)]
pub struct InitData {
    pub name: Location,
    pub value: u32,
    pub span: Location,
}

/// A struct-pattern field. `pattern` is [`NONE`] for the shorthand form.
#[derive(Clone, Copy, Debug)]
pub struct FieldPatData {
    pub name: Location,
    pub pattern: u32,
    pub span: Location,
}

#[derive(Clone, Copy, Debug)]
pub struct LambdaParamData {
    pub name: Location,
    pub ty: u32,
    pub span: Location,
}

/// One piece of a template literal: exactly one of the two is set.
#[derive(Clone, Copy, Debug)]
pub struct PartData {
    pub text: u32,
    pub hole: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct CtxBodyData {
    pub spread: u32,
    pub bind_start: u32,
    pub bind_len: u32,
    pub span: Location,
}

#[derive(Clone, Copy, Debug)]
pub struct CtxBindData {
    pub effect: u32,
    pub value: u32,
    pub span: Location,
}

/// A variant pattern's payload: `Some(x)` or `User { id, .. }`.
#[derive(Clone, Copy, Debug)]
pub struct PatPayloadData {
    /// `false` is the tuple form, and the range is into `pkids`; `true` is the
    /// record form, and it is into `fpats`.
    pub record: bool,
    /// `..` at the end. Record form only.
    pub rest: bool,
    pub start: u32,
    pub len: u32,
}

/// A `forall (name: Type) (cond => body)` quantifier expression.
/// `cond` is [`NONE`] when no `=>` antecedent is written.
#[derive(Clone, Copy, Debug)]
pub struct ForallData {
    pub name: Location,
    pub ty: TypeId,
    pub cond: u32,
    pub body: ExprId,
}

const _: () = assert!(std::mem::size_of::<BlockData>() == 24);
const _: () = assert!(std::mem::size_of::<StmtData>() == 24);
const _: () = assert!(std::mem::size_of::<ArmData>() == 20);
const _: () = assert!(std::mem::size_of::<InitData>() == 20);
const _: () = assert!(std::mem::size_of::<FieldPatData>() == 20);
const _: () = assert!(std::mem::size_of::<LambdaParamData>() == 20);
const _: () = assert!(std::mem::size_of::<PartData>() == 8);
const _: () = assert!(std::mem::size_of::<CtxBodyData>() == 20);
const _: () = assert!(std::mem::size_of::<CtxBindData>() == 16);
const _: () = assert!(std::mem::size_of::<PatPayloadData>() == 12);

// ---------------------------------------------------------------------------
// The arenas
// ---------------------------------------------------------------------------

/// Cold arenas allocated only for files that declare contracts, invariants, or
/// `forall` quantifiers. Keeping them behind one `Option<Box<...>>` avoids
/// four `Vec` headers (96 bytes) and four drops on every contract-free file.
#[derive(Clone, Default, Debug)]
struct ContractArenas {
    foralls: Vec<ForallData>,
    contracts: Vec<Contract>,
    contract_lists: Vec<List<Contract>>,
    invariants: Vec<Invariant>,
    refinement_clauses: Vec<RefinementClause>,
    refinement_exprs: Vec<ExprId>,
}

static EMPTY_CONTRACTS: Vec<Contract> = Vec::new();
static EMPTY_INVARIANTS: Vec<Invariant> = Vec::new();
static EMPTY_REFINEMENT_CLAUSES: Vec<RefinementClause> = Vec::new();
static EMPTY_REFINEMENT_EXPRS: Vec<ExprId> = Vec::new();

/// Everything below the declaration level of one file, plus the type
/// expressions, lists, doc lines and source a declaration's own fields name.
#[derive(Clone, Debug)]
pub struct Tree {
    /// One file per `Module`, hoisted out of every span.
    file: FileId,
    /// The text the spans index.
    ///
    /// The tree holds it because an identifier's text is `src[span]`. It is
    /// the source map's own text, shared rather than copied: a copy was a
    /// second write of every byte a build reads, into memory nothing had
    /// touched yet. A caller with only a `&str` pays that copy once, in
    /// [`parse`](crate::parsing::parser::parse).
    src: SourceText,

    nodes: Vec<Node>,
    /// Parallel to `nodes`. Split out rather than folded in because span-only
    /// access is the commonest read in the whole consumer surface — thirty-two
    /// sites in `expressions.rs`, about thirty-one in `formatting.rs` — and
    /// eight bytes of an otherwise thirty-two-byte record is a fourfold
    /// bandwidth difference for those passes.
    spans: Vec<Location>,
    pnodes: Vec<PNode>,
    pspans: Vec<Location>,

    /// Every variadic expression child list, end to end, in source order.
    kids: Vec<ExprId>,
    pkids: Vec<PatId>,
    tkids: Vec<TypeId>,
    /// Every dotted path — a pattern's and a named type's — end to end. A
    /// name is the source under its own span, so a path is a range of spans
    /// and the segments themselves are not stored anywhere.
    names: Vec<Location>,

    blocks: Vec<BlockData>,
    stmts: Vec<StmtData>,
    arms: Vec<ArmData>,
    inits: Vec<InitData>,
    fpats: Vec<FieldPatData>,
    lparams: Vec<LambdaParamData>,
    parts: Vec<PartData>,
    ctxb: Vec<CtxBodyData>,
    ctxbind: Vec<CtxBindData>,
    ppay: Vec<PatPayloadData>,

    types: Vec<TypeData>,

    /// Wide or owned leaves, kept out of the payload. Each is a small
    /// fraction of tokens, so a side table costs an indirection on the rare
    /// path rather than eight bytes on every node.
    ints: Vec<u128>,
    floats: Vec<f64>,
    /// Cooked string and template text, end to end: the only owned text left
    /// in the tree, and one allocation for the file rather than one per
    /// literal. A literal with no escape in it is not here: its text is the
    /// source's.
    cooked: String,
    /// Where each literal's text is, as [`text_of`] reads it.
    strs: Vec<(u32, u32)>,

    // -- the declaration level ----------------------------------------------
    //
    // Every list a declaration holds is a [`List`] into one of these, and
    // every doc comment a [`Docs`] into the last. A declaration's lists used
    // to be a `Vec` each and its doc lines a `String` each, which was most of
    // what the parser still allocated per declaration.
    generics: Vec<GenericParam>,
    params: Vec<Param>,
    fields: Vec<FieldDecl>,
    tfields: Vec<TupleField>,
    variants: Vec<Variant>,
    /// A trait's or an `impl`'s methods. A module-level `fn` is in the
    /// module's item list, not here.
    methods: Vec<FnDecl>,
    specs: Vec<ImportSpec>,
    /// Every doc comment line in the file, `///` and `//!` alike, as the
    /// location of its text. The lexer writes it and the tree adopts it whole.
    docs: Vec<Location>,
    /// Lazily allocated arenas for contracts, invariants, and `forall`.
    extras: Option<Box<ContractArenas>>,
}

impl Default for Tree {
    fn default() -> Tree {
        Tree::new(FileId(0), SourceText::default(), 0)
    }
}

/// The lengths of the three node arenas at a point in time.
///
/// These are the arenas something walks end to end: a node's `subtree` is a
/// range of its own arena, and the language server reads every node, pattern
/// and type in turn. Every other arena is read only through a range or an id
/// that a node or a declaration holds, so what a failed production left in
/// one is out of reach, and a rollback leaves it where it is.
#[derive(Clone, Copy, Debug)]
pub struct Mark {
    nodes: u32,
    pnodes: u32,
    types: u32,
}

impl Tree {
    /// An empty tree over `src`, which lexed to `tokens` tokens.
    ///
    /// The arenas are sized from the token count, which the parser knows
    /// exactly before it builds anything. A byte count — what this used to
    /// divide — moves with comments and identifier length, which add bytes and
    /// no nodes, so a dense file outgrew its arenas and paid a copy of
    /// everything written so far for each doubling, while a documented one
    /// held capacity it never used.
    ///
    /// Each figure is the most any of the goals workspaces (`ci`, `full` and
    /// `monorepo`) writes per token, rounded up by about a tenth: 0.10 child
    /// links, 0.09 names, 0.05 patterns and so on down. A file denser than
    /// that grows an arena once, which copies all of it; capacity a sparser
    /// one never writes costs nothing but address space. Expression nodes and
    /// types, the two arenas a dense file outgrows soonest, are sized past
    /// that, at 0.46 and 0.23 per token: measured on the goals workspaces,
    /// the copies the larger room saves cost more instructions and cache
    /// misses than the untouched room does. The declaration lists follow the same rule:
    /// 0.028 parameters and 0.011 generics per token. So do the small arenas a
    /// typical file still writes to — struct literal fields, lambda
    /// parameters, template parts, declared fields, variants, methods and
    /// specs, one entry per 40 to 250 tokens — since growing one from empty
    /// costs a handful of copies per file. Arenas that only some files touch,
    /// such as `context` bindings, start empty, and the literal tables are the
    /// lexer's own, taken by [`Tree::adopt_literals`].
    pub fn new(file: FileId, src: SourceText, tokens: usize) -> Tree {
        let per = |n: usize, d: usize| tokens.saturating_mul(n).checked_div(d).unwrap_or(0);
        Tree {
            file,
            src,
            nodes: Vec::with_capacity(per(23, 50)),
            spans: Vec::with_capacity(per(23, 50)),
            pnodes: Vec::with_capacity(per(1, 18)),
            pspans: Vec::with_capacity(per(1, 18)),
            kids: Vec::with_capacity(per(1, 9)),
            pkids: Vec::with_capacity(per(1, 40)),
            tkids: Vec::with_capacity(per(1, 29)),
            names: Vec::with_capacity(per(1, 10)),
            blocks: Vec::with_capacity(per(1, 40)),
            stmts: Vec::with_capacity(per(1, 50)),
            arms: Vec::with_capacity(per(1, 80)),
            inits: Vec::with_capacity(per(1, 38)),
            fpats: Vec::new(),
            lparams: Vec::with_capacity(per(1, 220)),
            parts: Vec::with_capacity(per(1, 135)),
            ctxb: Vec::new(),
            ctxbind: Vec::new(),
            ppay: Vec::with_capacity(per(1, 96)),
            types: Vec::with_capacity(per(23, 100)),
            ints: Vec::new(),
            floats: Vec::new(),
            cooked: String::new(),
            strs: Vec::new(),
            generics: Vec::with_capacity(per(1, 82)),
            params: Vec::with_capacity(per(1, 32)),
            fields: Vec::with_capacity(per(1, 145)),
            tfields: Vec::new(),
            variants: Vec::with_capacity(per(1, 220)),
            methods: Vec::with_capacity(per(1, 220)),
            specs: Vec::with_capacity(per(1, 87)),
            docs: Vec::new(),
            extras: None,
        }
    }

    // -- reading ------------------------------------------------------------

    pub fn file(&self) -> FileId {
        self.file
    }

    /// The whole of the text the spans index.
    pub fn source(&self) -> &str {
        &self.src
    }

    /// The text under a location. Empty if it does not describe one — every
    /// offset here came from the lexer, so in a correct front end that cannot
    /// happen, and a total accessor makes the one arrangement of bytes where
    /// it does a wrong answer rather than a panic.
    ///
    /// Inlined: building an identifier's view calls it, and the type checker
    /// builds one at every use of a name.
    #[inline]
    pub fn text(&self, at: Location) -> &str {
        self.src
            .get(at.start as usize..at.end as usize)
            .unwrap_or("")
    }

    pub fn span_of(&self, at: Location) -> Span {
        Span {
            file: self.file,
            start: at.start,
            end: at.end,
        }
    }

    pub fn span(&self, id: ExprId) -> Span {
        self.span_of(self.spans.get(id.index()).copied().unwrap_or_default())
    }

    pub fn pspan(&self, id: PatId) -> Span {
        self.span_of(self.pspans.get(id.index()).copied().unwrap_or_default())
    }

    pub fn kind(&self, id: ExprId) -> Kind {
        self.node(id).kind
    }

    pub fn pkind(&self, id: PatId) -> PatternKind {
        self.pnode(id).kind
    }

    fn node(&self, id: ExprId) -> &Node {
        self.nodes.get(id.index()).unwrap_or(&MISSING_NODE)
    }

    fn pnode(&self, id: PatId) -> &PNode {
        self.pnodes.get(id.index()).unwrap_or(&MISSING_PNODE)
    }

    fn type_data(&self, id: TypeId) -> &TypeData {
        self.types.get(id.index()).unwrap_or(&MISSING_TYPE)
    }

    /// The optional-id decoding, in one place.
    pub fn opt(&self, x: u32) -> Option<ExprId> {
        if x == NONE {
            None
        } else {
            Some(ExprId(x))
        }
    }

    pub fn opt_pat(&self, x: u32) -> Option<PatId> {
        if x == NONE {
            None
        } else {
            Some(PatId(x))
        }
    }

    pub fn opt_type(&self, x: u32) -> Option<TypeId> {
        if x == NONE {
            None
        } else {
            Some(TypeId(x))
        }
    }

    /// The one place a type payload is decoded.
    pub fn ty(&self, id: TypeId) -> TypeView<'_> {
        let n = self.type_data(id);
        let span = self.span_of(n.span);
        let p = n.payload;
        match n.kind {
            TypeKind::Named => {
                let path = self.slice(&self.names, p[0], p[1]);
                TypeView::Named {
                    path,
                    name: path.last().copied().unwrap_or(MISSING_NAME),
                    args: self.slice(&self.tkids, p[2], p[3]),
                    span,
                }
            }
            TypeKind::SelfType => TypeView::SelfType { span },
            TypeKind::Unit => TypeView::Unit { span },
            TypeKind::Tuple => TypeView::Tuple {
                elems: self.slice(&self.tkids, p[0], p[1]),
                span,
            },
            TypeKind::Array => TypeView::Array {
                elem: TypeId(p[0]),
                span,
            },
            TypeKind::Fn => TypeView::Fn {
                params: self.slice(&self.tkids, p[0], p[1]),
                ret: TypeId(p[2]),
                span,
            },
        }
    }

    pub fn type_span(&self, id: TypeId) -> Span {
        self.span_of(self.type_data(id).span)
    }

    /// The name of every named type the file writes, in arena order.
    pub fn type_heads(&self) -> impl Iterator<Item = &str> + '_ {
        (0..self.types.len() as u32).filter_map(|i| self.type_head(TypeId(i)))
    }

    /// The trailing segment of a named type's path — the name itself.
    pub fn type_head(&self, id: TypeId) -> Option<&str> {
        match self.ty(id) {
            TypeView::Named { name, .. } => Some(self.text(name)),
            _ => None,
        }
    }

    /// A named type's path as it was written, dots and all. For the diagnostic
    /// that quotes a type nobody declared.
    pub fn path_text(&self, path: &[Location]) -> String {
        let mut out = String::new();
        for (i, seg) in path.iter().enumerate() {
            if i > 0 {
                out.push('.');
            }
            out.push_str(self.text(*seg));
        }
        out
    }

    pub fn type_list(&self, l: TypeList) -> &[TypeId] {
        self.slice(&self.tkids, l.start, l.len)
    }

    /// Whether this file contains any contracts, struct invariants, or `forall`
    /// expressions. Used to skip contract passes in O(1) on contract-free files.
    #[inline]
    pub fn has_contracts(&self) -> bool {
        self.extras.is_some()
    }

    /// The contracts attached to a function declaration.
    pub fn fn_contracts(&self, id: u32) -> &[Contract] {
        if id == NONE {
            return &[];
        }
        self.extras
            .as_deref()
            .and_then(|extras| {
                let &list = extras.contract_lists.get(id as usize)?;
                Some(self.slice(&extras.contracts, list.start, list.len))
            })
            .unwrap_or(&[])
    }

    /// Record a non-empty contract list.
    pub fn push_contract_list(&mut self, list: List<Contract>) -> u32 {
        let extras = self.extras.get_or_insert_with(Default::default);
        let id = extras.contract_lists.len() as u32;
        extras.contract_lists.push(list);
        id
    }

    pub fn push_forall(&mut self, data: ForallData) -> u32 {
        let extras = self.extras.get_or_insert_with(Default::default);
        let id = extras.foralls.len() as u32;
        extras.foralls.push(data);
        id
    }

    /// The elements of one of a declaration's lists.
    pub fn list<T>(&self, l: List<T>) -> &[T]
    where
        Tree: Arena<T>,
    {
        self.slice(self.arena(), l.start, l.len)
    }

    /// A run of doc comment lines, one `&str` per line.
    pub fn doc_lines(&self, d: Docs) -> impl ExactSizeIterator<Item = &str> + Clone + '_ {
        self.slice(&self.docs, d.start, d.len)
            .iter()
            .map(|at| self.text(*at))
    }

    /// Where each line of a run is.
    pub fn doc_locations(&self, d: Docs) -> &[Location] {
        self.slice(&self.docs, d.start, d.len)
    }

    /// The same, owned: for the documentation and hover text that outlives
    /// the tree.
    pub fn docs(&self, d: Docs) -> Vec<String> {
        self.doc_lines(d).map(str::to_string).collect()
    }

    /// The text a declaration's name was written with.
    pub fn name(&self, n: crate::parsing::tree::Name) -> &str {
        self.text(Location {
            start: n.span.start,
            end: n.span.end,
        })
    }

    pub fn block(&self, id: BlockId) -> BlockData {
        self.blocks.get(id.index()).copied().unwrap_or(BlockData {
            stmts_start: 0,
            stmts_len: 0,
            tail: NONE,
            span: Location::default(),
            broken: false,
        })
    }

    pub fn block_span(&self, id: BlockId) -> Span {
        self.span_of(self.block(id).span)
    }

    pub fn ctx_body(&self, id: CtxBodyId) -> CtxBodyData {
        self.ctxb.get(id.index()).copied().unwrap_or(CtxBodyData {
            spread: NONE,
            bind_start: 0,
            bind_len: 0,
            span: Location::default(),
        })
    }

    pub fn stmts_at(&self, start: u32, len: u32) -> &[StmtData] {
        self.slice(&self.stmts, start, len)
    }

    pub fn bindings_at(&self, start: u32, len: u32) -> &[CtxBindData] {
        self.slice(&self.ctxbind, start, len)
    }

    pub fn fpats_at(&self, start: u32, len: u32) -> &[FieldPatData] {
        self.slice(&self.fpats, start, len)
    }

    pub fn pkids_at(&self, start: u32, len: u32) -> &[PatId] {
        self.slice(&self.pkids, start, len)
    }

    pub fn payload(&self, at: u32) -> Option<PatPayloadData> {
        if at == NONE {
            None
        } else {
            self.ppay.get(at as usize).copied()
        }
    }

    /// One piece of a template literal. `PartData` holds two words and exactly
    /// one of them is set, so the discrimination belongs here rather than at
    /// every reader.
    pub fn part(&self, p: PartData) -> PartView<'_> {
        if p.hole == NONE {
            PartView::Text(self.str_at(p.text))
        } else {
            PartView::Hole(ExprId(p.hole))
        }
    }

    /// Whether an expression is a type path: a name, the dot form, or either of
    /// those under type arguments or a qualifier.
    ///
    /// Iterative rather than recursive because `Generic` and `Field` chain, and
    /// the flat tree makes walking a chain a loop rather than a call.
    pub fn is_type_path(&self, id: ExprId) -> bool {
        let mut at = id;
        loop {
            match self.expr(at) {
                ExprView::Ident { .. } | ExprView::DotVariant { .. } => return true,
                ExprView::Generic { base, .. } | ExprView::Field { base, .. } => at = base,
                _ => return false,
            }
        }
    }

    /// The expression under any number of type-argument layers. A method call
    /// is a `Field` whose base is a value, and `xs.fold<Int>(...)` puts a
    /// `Generic` between the call and the field.
    pub fn strip_type_args(&self, id: ExprId) -> ExprId {
        let mut at = id;
        while let ExprView::Generic { base, .. } = self.expr(at) {
            at = base;
        }
        at
    }

    /// A bounded slice of any arena.
    ///
    /// Total rather than an index expression for the same reason [`Tree::text`]
    /// is: a range in a payload was written by the builder three lines below
    /// the read, so out of bounds is unreachable, and a wrong answer beats a
    /// panic on the day it is not.
    fn slice<'t, T>(&'t self, v: &'t [T], start: u32, len: u32) -> &'t [T] {
        let a = start as usize;
        let b = a.saturating_add(len as usize);
        v.get(a..b).unwrap_or(&[])
    }

    /// The raw arenas.
    ///
    /// For the benchmark's structural check, which is what verifies the
    /// post-order and `subtree` invariants the module comment promises — no
    /// pass reads `subtree` yet, so without a checker the field would be
    /// believed rather than known until the first pass that depends on it.
    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    pub fn pat_nodes(&self) -> &[PNode] {
        &self.pnodes
    }

    /// Every type this file wrote down, in one arena. The language server asks
    /// which of them a cursor is inside, and a type is reached from whichever
    /// declaration named it rather than by scanning — so without this there is
    /// no way to ask the question of a whole file at once.
    pub fn type_nodes(&self) -> &[TypeData] {
        &self.types
    }

    /// How many nodes, blocks and so on this tree holds. For the benchmark and
    /// for reporting; nothing in the compiler reads it.
    pub fn counts(&self) -> [usize; 6] {
        [
            self.nodes.len(),
            self.pnodes.len(),
            self.kids.len(),
            self.stmts.len(),
            self.types.len(),
            self.strs.len(),
        ]
    }

    // -- the view façade ----------------------------------------------------

    /// The one place a payload is decoded.
    ///
    /// Every field of every variant is named here and nowhere else, so a
    /// builder that writes `lhs` where the reader expects `rhs` is a single
    /// wrong line in a single exhaustive `match` rather than a class of
    /// mistake spread across the parser.
    pub fn expr(&self, id: ExprId) -> ExprView<'_> {
        let n = self.node(id);
        let span = self.span(id);
        let p = n.payload;
        if let Some(op) = n.kind.binop() {
            return ExprView::Binary {
                op,
                lhs: ExprId(p[0]),
                rhs: ExprId(p[1]),
                op_span: self.span_of(Location {
                    start: p[2],
                    end: p[3],
                }),
                span,
            };
        }
        if let Some(op) = n.kind.unop() {
            return ExprView::Unary {
                op,
                operand: ExprId(p[0]),
                span,
            };
        }
        match n.kind {
            Kind::Int => ExprView::Int {
                value: self.int_at(p[0]),
                raw: self.text(Location {
                    start: p[1],
                    end: p[2],
                }),
                span,
            },
            Kind::Float => ExprView::Float {
                value: self.float_at(p[0]),
                raw: self.text(Location {
                    start: p[1],
                    end: p[2],
                }),
                span,
            },
            Kind::Str => ExprView::Str {
                value: self.str_at(p[0]),
                span,
            },
            Kind::Char => ExprView::Char {
                value: char::from_u32(p[0]).unwrap_or('\u{0}'),
                span,
            },
            Kind::True => ExprView::Bool { value: true, span },
            Kind::False => ExprView::Bool { value: false, span },
            Kind::Template => ExprView::Template {
                parts: self.slice(&self.parts, p[0], p[1]),
                span,
            },
            Kind::Ident => {
                let at = Location {
                    start: span.start,
                    end: span.end,
                };
                ExprView::Ident {
                    name: self.text(at),
                    span,
                }
            }
            Kind::SelfValue => ExprView::SelfValue { span },
            Kind::ReturnValue => ExprView::ReturnValue { span },
            Kind::Forall => self.forall_view(p[0], span),
            Kind::Ctx => ExprView::Ctx { span },
            Kind::DotVariant => {
                let at = Location {
                    start: p[0],
                    end: p[1],
                };
                ExprView::DotVariant {
                    name: self.text(at),
                    name_span: self.span_of(at),
                    span,
                }
            }
            Kind::Unit => ExprView::Unit { span },
            Kind::Array => ExprView::Array {
                elems: self.slice(&self.kids, p[0], p[1]),
                span,
            },
            Kind::Tuple => ExprView::Tuple {
                elems: self.slice(&self.kids, p[0], p[1]),
                span,
            },
            Kind::Block => ExprView::Block {
                block: BlockId(p[0]),
                span,
            },
            Kind::If => ExprView::If {
                cond: ExprId(p[0]),
                then: BlockId(p[1]),
                else_: ExprId(p[2]),
                span,
            },
            Kind::Match => ExprView::Match {
                scrutinee: ExprId(p[0]),
                arms: self.slice(&self.arms, p[1], p[2]),
                span,
            },
            Kind::ContextExpr => ExprView::ContextExpr {
                body: CtxBodyId(p[0]),
                span,
            },
            Kind::Lambda => ExprView::Lambda {
                params: self.slice(&self.lparams, p[0], p[1]),
                ret: self.opt_type(p[2]),
                body: ExprId(p[3]),
                span,
            },
            Kind::Field => {
                let at = Location {
                    start: p[1],
                    end: p[2],
                };
                ExprView::Field {
                    base: ExprId(p[0]),
                    name: self.text(at),
                    name_span: self.span_of(at),
                    span,
                }
            }
            Kind::TupleIndex => ExprView::TupleIndex {
                base: ExprId(p[0]),
                index: p[1],
                index_span: self.span_of(Location {
                    start: p[2],
                    end: p[3],
                }),
                span,
            },
            Kind::Call => ExprView::Call {
                callee: ExprId(p[0]),
                args: self.slice(&self.kids, p[1], p[2]),
                span,
            },
            Kind::Index => ExprView::Index {
                base: ExprId(p[0]),
                index: ExprId(p[1]),
                span,
            },
            Kind::Try => ExprView::Try {
                base: ExprId(p[0]),
                span,
            },
            Kind::Generic => ExprView::Generic {
                base: ExprId(p[0]),
                args: self.slice(&self.tkids, p[1], p[2]),
                span,
            },
            Kind::StructLit => ExprView::StructLit {
                head: self.opt(p[0]),
                spread: self.opt(p[1]),
                fields: self.slice(&self.inits, p[2], p[3]),
                span,
            },
            Kind::Error => ExprView::Error { span },
            // Every operator kind was answered above.
            Kind::Neg
            | Kind::Not
            | Kind::BitNot
            | Kind::Or
            | Kind::And
            | Kind::Eq
            | Kind::Ne
            | Kind::Lt
            | Kind::Le
            | Kind::Gt
            | Kind::Ge
            | Kind::BitOr
            | Kind::BitXor
            | Kind::BitAnd
            | Kind::Add
            | Kind::Sub
            | Kind::Mul
            | Kind::Div
            | Kind::Rem => ExprView::Unit { span },
        }
    }

    #[cold]
    #[inline(never)]
    fn forall_view(&self, idx: u32, span: Span) -> ExprView<'_> {
        let data = self
            .extras
            .as_deref()
            .and_then(|e| e.foralls.get(idx as usize))
            .copied()
            .unwrap_or(ForallData {
                name: MISSING_NAME,
                ty: TypeId(0),
                cond: NONE,
                body: ExprId(0),
            });
        ExprView::Forall {
            name: data.name,
            ty: data.ty,
            cond: self.opt(data.cond),
            body: data.body,
            span,
        }
    }

    pub fn pat(&self, id: PatId) -> PatView<'_> {
        let n = self.pnode(id);
        let span = self.pspan(id);
        let p = n.payload;
        match n.kind {
            PatternKind::Wild => PatView::Wild { span },
            PatternKind::Bind => {
                let at = Location {
                    start: p[0],
                    end: p[1],
                };
                PatView::Bind {
                    name: self.text(at),
                    name_span: self.span_of(at),
                    sub: self.opt_pat(p[2]),
                    span,
                }
            }
            PatternKind::LitInt => PatView::LitInt {
                value: self.int_at(p[0]),
                negative: p[3] != 0,
                raw: self.text(Location {
                    start: p[1],
                    end: p[2],
                }),
                span,
            },
            PatternKind::LitFloat => PatView::LitFloat {
                value: self.float_at(p[0]),
                negative: p[3] != 0,
                raw: self.text(Location {
                    start: p[1],
                    end: p[2],
                }),
                span,
            },
            PatternKind::LitStr => PatView::LitStr {
                value: self.str_at(p[0]),
                span,
            },
            PatternKind::LitChar => PatView::LitChar {
                value: char::from_u32(p[0]).unwrap_or('\u{0}'),
                span,
            },
            PatternKind::LitTrue => PatView::LitBool { value: true, span },
            PatternKind::LitFalse => PatView::LitBool { value: false, span },
            PatternKind::Path => {
                let path = self.slice(&self.names, p[0], p[1]);
                let (head, rest) =
                    (path.split_first()).map_or((MISSING_NAME, &[][..]), |(h, r)| (*h, r));
                PatView::Path {
                    path,
                    head,
                    rest,
                    dotted: p[3] != 0,
                    payload: self.payload(p[2]),
                    span,
                }
            }
            PatternKind::Unit => PatView::Unit { span },
            PatternKind::Tuple => PatView::Tuple {
                elems: self.slice(&self.pkids, p[0], p[1]),
                span,
            },
            PatternKind::Array => PatView::Array {
                elems: self.slice(&self.pkids, p[0], p[1]),
                // `Option<Option<Ident>>`: absent, present and anonymous, or
                // present and named.
                rest: match p[2] {
                    0 => None,
                    1 => Some(None),
                    _ => Some(self.names.get(p[3] as usize).copied()),
                },
                span,
            },
            PatternKind::Or => PatView::Or {
                alts: self.slice(&self.pkids, p[0], p[1]),
                span,
            },
            PatternKind::Error => PatView::Error { span },
        }
    }

    // -- building -----------------------------------------------------------
    //
    // Append-only, and used by the parser and by nothing else. A production
    // records `len()` before its children and calls one of these after them,
    // which is the whole of the flattening transformation.

    /// The id the next expression node will get, which is what a production
    /// records before it parses its children.
    pub fn next_node(&self) -> u32 {
        self.nodes.len() as u32
    }

    pub fn next_pat(&self) -> u32 {
        self.pnodes.len() as u32
    }

    /// Where `id`'s subtree begins. A postfix chain reads it to give the node
    /// it is about to append the same start its base had, which is what makes
    /// `x.f().g()` one subtree rather than three overlapping ones.
    pub fn subtree_start(&self, id: ExprId) -> u32 {
        let s = self.node(id).subtree;
        id.0.saturating_add(1).saturating_sub(s)
    }

    pub fn push(&mut self, kind: Kind, payload: [u32; 4], span: Span, start: u32) -> ExprId {
        let id = self.nodes.len() as u32;
        let subtree = id.saturating_sub(start).saturating_add(1);
        self.nodes.push(Node {
            kind,
            subtree,
            payload,
        });
        self.spans.push(Location::of(span));
        ExprId(id)
    }

    pub fn ppush(&mut self, kind: PatternKind, payload: [u32; 4], span: Span, start: u32) -> PatId {
        let id = self.pnodes.len() as u32;
        let subtree = id.saturating_sub(start).saturating_add(1);
        self.pnodes.push(PNode {
            kind,
            subtree,
            payload,
        });
        self.pspans.push(Location::of(span));
        PatId(id)
    }

    /// Appends `items` to the side table their type lives in, and returns
    /// where they start and how many there are.
    pub fn append<T: Column>(&mut self, items: &[T]) -> (u32, u32) {
        let list = T::column(self);
        let at = list.len() as u32;
        list.extend_from_slice(items);
        (at, items.len() as u32)
    }

    pub fn push_name(&mut self, at: Location) -> u32 {
        let i = self.names.len() as u32;
        self.names.push(at);
        i
    }

    pub fn push_block(&mut self, d: BlockData) -> BlockId {
        self.blocks.push(d);
        BlockId(self.blocks.len().saturating_sub(1) as u32)
    }

    pub fn push_ctx_body(&mut self, d: CtxBodyData) -> CtxBodyId {
        self.ctxb.push(d);
        CtxBodyId(self.ctxb.len().saturating_sub(1) as u32)
    }

    pub fn push_payload(&mut self, d: PatPayloadData) -> u32 {
        self.ppay.push(d);
        self.ppay.len().saturating_sub(1) as u32
    }

    pub fn push_tkids(&mut self, ids: &[TypeId]) -> TypeList {
        let at = self.tkids.len() as u32;
        self.tkids.extend_from_slice(ids);
        TypeList {
            start: at,
            len: ids.len() as u32,
        }
    }

    pub fn push_type(&mut self, kind: TypeKind, payload: [u32; 4], span: Span) -> TypeId {
        self.types.push(TypeData {
            kind,
            payload,
            span: Location::of(span),
        });
        TypeId(self.types.len().saturating_sub(1) as u32)
    }

    /// The integer at `at` in the literal table, as the lexer read it.
    pub(crate) fn int_at(&self, at: u32) -> u128 {
        self.ints.get(at as usize).copied().unwrap_or(0)
    }

    /// The float at `at` in the literal table, as the lexer read it.
    pub(crate) fn float_at(&self, at: u32) -> f64 {
        self.floats.get(at as usize).copied().unwrap_or(0.0)
    }

    pub fn push_str(&mut self, v: &str) -> u32 {
        let at = |len: usize| u32::try_from(self.src.len().saturating_add(len)).unwrap_or(u32::MAX);
        let start = at(self.cooked.len());
        self.cooked.push_str(v);
        let end = at(self.cooked.len());
        self.strs.push((start, end));
        self.strs.len().saturating_sub(1) as u32
    }

    /// The text at `at`: a string the lexer read, or one [`Tree::push_str`]
    /// stored.
    pub(crate) fn str_at(&self, at: u32) -> &str {
        self.strs
            .get(at as usize)
            .map_or("", |&at| text_of(&self.src, &self.cooked, at))
    }

    /// Append one element to a declaration's arena. A list is the run of
    /// these between two [`Tree::len_of`] readings: nothing inside a
    /// declaration's list can append to that same arena, so the run is
    /// contiguous.
    pub fn add<T>(&mut self, v: T)
    where
        Tree: Arena<T>,
    {
        self.arena_mut().push(v);
    }

    /// How many elements one of the declaration arenas holds, which is
    /// where the next list cut from it starts.
    pub fn len_of<T>(&self) -> u32
    where
        Tree: Arena<T>,
    {
        self.arena().len() as u32
    }

    /// Everything appended to `T`'s arena since `start`, as a list.
    pub fn since<T>(&self, start: u32) -> List<T>
    where
        Tree: Arena<T>,
    {
        List::new(start, self.len_of::<T>().saturating_sub(start))
    }

    /// Moves this tree to `to`: every span in it names `to` instead of the
    /// file it was parsed as. The expression arenas hold locations rather than
    /// spans, so only the declaration lists are walked.
    pub fn refile(&mut self, to: FileId) {
        self.file = to;
        let at = |s: &mut Span| refile(s, to);
        let name = |n: &mut crate::parsing::tree::Name| refile(&mut n.span, to);
        for g in &mut self.generics {
            name(&mut g.name);
            at(&mut g.span);
        }
        for p in &mut self.params {
            name(&mut p.name);
            at(&mut p.span);
        }
        for f in &mut self.fields {
            name(&mut f.name);
            at(&mut f.span);
        }
        for f in &mut self.tfields {
            at(&mut f.span);
        }
        for v in &mut self.variants {
            name(&mut v.name);
            at(&mut v.span);
        }
        for m in &mut self.methods {
            name(&mut m.name);
            at(&mut m.span);
        }
        for s in &mut self.specs {
            name(&mut s.name);
            if let Some(alias) = &mut s.alias {
                name(alias);
            }
            at(&mut s.span);
        }
        if let Some(extras) = self.extras.as_deref_mut() {
            for c in &mut extras.contracts {
                at(&mut c.span);
            }
            for inv in &mut extras.invariants {
                at(&mut inv.span);
            }
            for clause in &mut extras.refinement_clauses {
                at(&mut clause.span);
                match &mut clause.kind {
                    RefinementClauseKind::Project { .. } => {}
                    RefinementClauseKind::Init { name: n, .. }
                    | RefinementClauseKind::Step { name: n, .. }
                    | RefinementClauseKind::Internal { name: n, .. } => name(n),
                }
            }
        }
    }

    /// Take the lexer's literal tables as this tree's, so a literal token's
    /// [`Tokens::literal`](crate::parsing::lexer::Tokens::literal) indexes
    /// its value here: nothing is copied, literal by literal, into the tree.
    pub fn adopt_literals(&mut self, literals: Literals) {
        Literals {
            ints: self.ints,
            floats: self.floats,
            cooked: self.cooked,
            strs: self.strs,
        } = literals;
    }

    /// Take the lexer's doc comment lines as this tree's. A [`Docs`] the
    /// lexer handed out then reads the same lines here.
    pub fn adopt_docs(&mut self, docs: Vec<Location>) {
        self.docs = docs;
    }

    /// Append doc lines, as one run.
    pub fn push_docs(&mut self, lines: &[Location]) -> Docs {
        let start = self.docs.len() as u32;
        self.docs.extend_from_slice(lines);
        Docs {
            start,
            len: lines.len() as u32,
        }
    }

    /// The node arenas' lengths, for a rollback.
    pub fn mark(&self) -> Mark {
        Mark {
            nodes: self.nodes.len() as u32,
            pnodes: self.pnodes.len() as u32,
            types: self.types.len() as u32,
        }
    }

    /// Drop every node appended since `m`.
    ///
    /// The four sites that catch `Bail` and carry on — `module`, `block_inner`
    /// twice, `match_expr`, and the two declaration bodies — leave nodes in
    /// the arenas that nothing references. They are harmless for correctness,
    /// but they sit inside the `subtree` count of whichever enclosing node
    /// recorded its start before them, and in every walk over all nodes, so
    /// rewinding is what keeps "descendants and self" exact on a file with a
    /// syntax error in it. Nothing abandoned is reachable, so this is always
    /// safe where it is called.
    pub fn rewind(&mut self, m: Mark) {
        self.nodes.truncate(m.nodes as usize);
        self.spans.truncate(m.nodes as usize);
        self.pnodes.truncate(m.pnodes as usize);
        self.pspans.truncate(m.pnodes as usize);
        self.types.truncate(m.types as usize);
    }
}

/// Which of the tree's arenas holds a `T`, so that [`Tree::list`] and
/// [`Tree::add`] are one method each rather than one per declaration list.
pub trait Arena<T> {
    fn arena(&self) -> &Vec<T>;
    fn arena_mut(&mut self) -> &mut Vec<T>;
}

macro_rules! arena {
    ($t:ty, $field:ident) => {
        impl Arena<$t> for Tree {
            fn arena(&self) -> &Vec<$t> {
                &self.$field
            }
            fn arena_mut(&mut self) -> &mut Vec<$t> {
                &mut self.$field
            }
        }
    };
}

arena!(GenericParam, generics);
arena!(Param, params);
arena!(FieldDecl, fields);
arena!(TupleField, tfields);
arena!(Variant, variants);
arena!(FnDecl, methods);
arena!(ImportSpec, specs);

impl Arena<Contract> for Tree {
    fn arena(&self) -> &Vec<Contract> {
        self.extras
            .as_deref()
            .map_or(&EMPTY_CONTRACTS, |e| &e.contracts)
    }
    fn arena_mut(&mut self) -> &mut Vec<Contract> {
        &mut self.extras.get_or_insert_with(Default::default).contracts
    }
}

impl Arena<Invariant> for Tree {
    fn arena(&self) -> &Vec<Invariant> {
        self.extras
            .as_deref()
            .map_or(&EMPTY_INVARIANTS, |e| &e.invariants)
    }
    fn arena_mut(&mut self) -> &mut Vec<Invariant> {
        &mut self.extras.get_or_insert_with(Default::default).invariants
    }
}

impl Arena<RefinementClause> for Tree {
    fn arena(&self) -> &Vec<RefinementClause> {
        self.extras
            .as_deref()
            .map_or(&EMPTY_REFINEMENT_CLAUSES, |e| &e.refinement_clauses)
    }
    fn arena_mut(&mut self) -> &mut Vec<RefinementClause> {
        &mut self
            .extras
            .get_or_insert_with(Default::default)
            .refinement_clauses
    }
}

impl Arena<ExprId> for Tree {
    fn arena(&self) -> &Vec<ExprId> {
        self.extras
            .as_deref()
            .map_or(&EMPTY_REFINEMENT_EXPRS, |e| &e.refinement_exprs)
    }
    fn arena_mut(&mut self) -> &mut Vec<ExprId> {
        &mut self
            .extras
            .get_or_insert_with(Default::default)
            .refinement_exprs
    }
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/// One expression node, decoded.
///
/// Every binding is `Copy`, so a consumer's `match` arm loses the `&` and `*`
/// noise it has today rather than gaining any. Constructing one is a jump
/// table on `kind` and three or four loads the pass was going to do anyway;
/// the phase this representation exists to speed up *builds* the tree and
/// never views it.
#[derive(Clone, Copy, Debug)]
pub enum ExprView<'t> {
    Int {
        value: u128,
        raw: &'t str,
        span: Span,
    },
    Float {
        value: f64,
        raw: &'t str,
        span: Span,
    },
    Str {
        value: &'t str,
        span: Span,
    },
    Char {
        value: char,
        span: Span,
    },
    Bool {
        value: bool,
        span: Span,
    },
    Template {
        parts: &'t [PartData],
        span: Span,
    },
    Ident {
        name: &'t str,
        span: Span,
    },
    SelfValue {
        span: Span,
    },
    ReturnValue {
        span: Span,
    },
    Forall {
        name: Location,
        ty: TypeId,
        cond: Option<ExprId>,
        body: ExprId,
        span: Span,
    },
    Ctx {
        span: Span,
    },
    DotVariant {
        name: &'t str,
        name_span: Span,
        span: Span,
    },
    Unit {
        span: Span,
    },
    Array {
        elems: &'t [ExprId],
        span: Span,
    },
    Tuple {
        elems: &'t [ExprId],
        span: Span,
    },
    Block {
        block: BlockId,
        span: Span,
    },
    If {
        cond: ExprId,
        then: BlockId,
        else_: ExprId,
        span: Span,
    },
    Match {
        scrutinee: ExprId,
        arms: &'t [ArmData],
        span: Span,
    },
    ContextExpr {
        body: CtxBodyId,
        span: Span,
    },
    Lambda {
        params: &'t [LambdaParamData],
        ret: Option<TypeId>,
        body: ExprId,
        span: Span,
    },
    Unary {
        op: UnOp,
        operand: ExprId,
        span: Span,
    },
    Binary {
        op: BinOp,
        lhs: ExprId,
        rhs: ExprId,
        op_span: Span,
        span: Span,
    },
    Field {
        base: ExprId,
        name: &'t str,
        name_span: Span,
        span: Span,
    },
    TupleIndex {
        base: ExprId,
        index: u32,
        index_span: Span,
        span: Span,
    },
    Call {
        callee: ExprId,
        args: &'t [ExprId],
        span: Span,
    },
    Index {
        base: ExprId,
        index: ExprId,
        span: Span,
    },
    Try {
        base: ExprId,
        span: Span,
    },
    Generic {
        base: ExprId,
        args: &'t [TypeId],
        span: Span,
    },
    /// `head` is the type path of `World { ... }`, and `None` for the
    /// anonymous `{ ... }`, whose type comes from what it is checked against.
    StructLit {
        head: Option<ExprId>,
        spread: Option<ExprId>,
        fields: &'t [InitData],
        span: Span,
    },
    Error {
        span: Span,
    },
}

const _: () = assert!(std::mem::size_of::<ExprView<'_>>() == 48);

/// One piece of a template literal, decoded.
#[derive(Clone, Copy, Debug)]
pub enum PartView<'t> {
    Text(&'t str),
    Hole(ExprId),
}

/// One type node, decoded.
#[derive(Clone, Copy, Debug)]
pub enum TypeView<'t> {
    Named {
        path: &'t [Location],
        /// The path's last segment, the name itself.
        name: Location,
        args: &'t [TypeId],
        span: Span,
    },
    SelfType {
        span: Span,
    },
    Unit {
        span: Span,
    },
    Tuple {
        elems: &'t [TypeId],
        span: Span,
    },
    Array {
        elem: TypeId,
        span: Span,
    },
    Fn {
        params: &'t [TypeId],
        ret: TypeId,
        span: Span,
    },
}

impl TypeView<'_> {
    pub fn span(&self) -> Span {
        match *self {
            TypeView::Named { span, .. }
            | TypeView::SelfType { span }
            | TypeView::Unit { span }
            | TypeView::Tuple { span, .. }
            | TypeView::Array { span, .. }
            | TypeView::Fn { span, .. } => span,
        }
    }
}

/// One pattern node, decoded.
#[derive(Clone, Copy, Debug)]
pub enum PatView<'t> {
    Wild {
        span: Span,
    },
    Bind {
        name: &'t str,
        name_span: Span,
        sub: Option<PatId>,
        span: Span,
    },
    LitInt {
        value: u128,
        negative: bool,
        raw: &'t str,
        span: Span,
    },
    LitFloat {
        value: f64,
        negative: bool,
        raw: &'t str,
        span: Span,
    },
    LitStr {
        value: &'t str,
        span: Span,
    },
    LitChar {
        value: char,
        span: Span,
    },
    LitBool {
        value: bool,
        span: Span,
    },
    Path {
        path: &'t [Location],
        /// The path's first segment, and the others.
        head: Location,
        rest: &'t [Location],
        dotted: bool,
        payload: Option<PatPayloadData>,
        span: Span,
    },
    Unit {
        span: Span,
    },
    Tuple {
        elems: &'t [PatId],
        span: Span,
    },
    Array {
        elems: &'t [PatId],
        rest: Option<Option<Location>>,
        span: Span,
    },
    Or {
        alts: &'t [PatId],
        span: Span,
    },
    /// A region of a pattern that did not parse — see [`PatternKind::Error`].
    Error {
        span: Span,
    },
}

/// A side table of [`Tree`] that [`Tree::append`] can append to.
pub trait Column: Copy {
    fn column(tree: &mut Tree) -> &mut Vec<Self>;
}

macro_rules! columns {
    ($($ty:ty => $field:ident),* $(,)?) => {
        $(impl Column for $ty {
            fn column(tree: &mut Tree) -> &mut Vec<Self> {
                &mut tree.$field
            }
        })*
    };
}

columns! {
    ExprId => kids,
    PatId => pkids,
    Location => names,
    StmtData => stmts,
    ArmData => arms,
    InitData => inits,
    FieldPatData => fpats,
    LambdaParamData => lparams,
    PartData => parts,
    CtxBindData => ctxbind,
}
