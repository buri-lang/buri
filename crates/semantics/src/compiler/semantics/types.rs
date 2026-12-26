//! Types, the nominal tables, and unification.
//!
//! The type system is nominal throughout: every type has a declaration, and
//! trait conformance is declared rather than inferred from shape. That is what
//! makes checking `T: Ordered` one lookup in one table keyed by `(trait, type)`
//! rather than a search (SPEC 5.12.1), and it is why nothing in this module
//! needs a fixpoint (guides/compile-speed.md).

use crate::compiler::semantics::layered::{
    Dense, DenseId, IdMap, Layered, LayeredMap, Mint, Table,
};
use crate::diagnostics::Span;
use crate::hash::Map as HashMap;
use crate::parsing::flat::List;
use crate::parsing::tree;
use crate::profile::Tally;
use std::fmt::Write as _;

// ---------------------------------------------------------------------------
// Identifiers
// ---------------------------------------------------------------------------

macro_rules! id_type {
    ($name:ident) => {
        id_type!($name, pub u32);
    };
    // An id only its table mints: see `layered::Table`.
    (minted $name:ident) => {
        id_type!($name, u32);
    };
    ($name:ident, $($field:tt)*) => {
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
        pub struct $name($($field)*);
        impl $name {
            pub fn index(self) -> usize {
                self.0 as usize
            }
        }
        impl DenseId for $name {
            fn from_index(i: usize, _: Mint) -> Self {
                $name(i as u32)
            }
            fn to_index(self) -> usize {
                self.0 as usize
            }
        }
    };
}

id_type!(minted ModuleId);
id_type!(minted TyConId);
id_type!(minted FnId);
id_type!(minted TraitId);
id_type!(minted ConstId);
id_type!(minted ContextDeclId);
id_type!(minted CtxTypeId);
id_type!(minted TyVarId);
id_type!(minted VariantId);
id_type!(minted FieldId);
id_type!(minted MethodId);
id_type!(minted LocalId);

// `FuncIdx` is an index into `Program::funcs`: one concrete function, after
// monomorphization. Deliberately not `FnId`, which indexes the *declaration*
// table. The two are different spaces, and while both were spelled `FnId` a
// backend pass could read `tables.fn_info(func)` on a monomorphized call and
// silently name a different function.
id_type!(minted FuncIdx);

impl ModuleId {
    /// The synthetic module the primitive types are declared in. No module
    /// is loaded under it: see [`crate::compiler::modules::Modules::owner`].
    pub const PRIMITIVES: ModuleId = ModuleId(u32::MAX);
}

/// The standard library types the compiler names, at the ids every
/// compilation gives them.
///
/// Every loader loads the prelude's modules first, with what they import,
/// and the checker mints ids in load order after the primitives'. So these
/// ids are fixed by the standard library's text, as `Prim::con`'s are by
/// `Prim`'s order. `cli/src/compiler/tests/known.rs` checks each against the
/// declaration it names, in every way a compilation opens.
impl TyConId {
    pub const OPTION: TyConId = TyConId(16);
    pub const REQUEST: TyConId = TyConId(30);
    pub const RESPONSE: TyConId = TyConId(31);
    pub const SCOPE: TyConId = TyConId(33);
    pub const ORDER: TyConId = TyConId(38);
    pub const RESULT: TyConId = TyConId(42);
    pub const RANGE_ERROR: TyConId = TyConId(43);
}

/// The standard library traits the compiler names, for the reason
/// [`TyConId::OPTION`] gives. An operator's trait has its method first.
impl TraitId {
    pub const ALLOCATOR: TraitId = TraitId(0);
    pub const EQUAL: TraitId = TraitId(18);
    pub const ORDERED: TraitId = TraitId(19);
    pub const SHOW: TraitId = TraitId(20);
    pub const HASH: TraitId = TraitId(21);
    pub const ADD: TraitId = TraitId(22);
    pub const SUBTRACT: TraitId = TraitId(23);
    pub const MULTIPLY: TraitId = TraitId(24);
    pub const DIVIDE: TraitId = TraitId(25);
    pub const REMAINDER: TraitId = TraitId(26);
    pub const NEGATE: TraitId = TraitId(27);
    pub const BOUNDED: TraitId = TraitId(28);
    pub const CHECKED: TraitId = TraitId(29);
    pub const WRAPPING: TraitId = TraitId(30);
    pub const SATURATING: TraitId = TraitId(31);
}

/// The variants `core/option`, `core/result`, `core/order` and `core/json` declare, in their
/// order, which the backends already depend on.
impl MethodId {
    /// A trait's first method, which is a derivable trait's only one.
    pub const FIRST: MethodId = MethodId(0);
}

impl VariantId {
    /// An enum's first variant: `Some`, `Ok`, `Less`.
    pub const FIRST: VariantId = VariantId(0);
    pub const SOME: VariantId = VariantId(0);
    pub const NONE: VariantId = VariantId(1);
    pub const OK: VariantId = VariantId(0);
    pub const ERR: VariantId = VariantId(1);
    pub const LESS: VariantId = VariantId(0);
    pub const EQUAL: VariantId = VariantId(1);
    pub const GREATER: VariantId = VariantId(2);
    /// `core/json`'s `Json`, which declares `Null` first.
    pub const JSON_BOOL: VariantId = VariantId(1);
    pub const JSON_NUM: VariantId = VariantId(2);
    pub const JSON_STR: VariantId = VariantId(3);

    /// The variant at `i` in a standard library declaration that fixes its
    /// order, as `ui/style`'s does.
    pub const fn declared(i: usize) -> VariantId {
        VariantId(i as u32)
    }
}

impl FieldId {
    /// A declaration's first field: the payload of `Some`, `Ok` and `Err`.
    pub const FIRST: FieldId = FieldId(0);
    /// `core/number`'s `RangeError`: the value, then its target.
    pub const RANGE_ERROR_VALUE: FieldId = FieldId(0);
    pub const RANGE_ERROR_TARGET: FieldId = FieldId(1);

    /// The field at `i` in a standard library declaration that fixes its
    /// order, as `ui/node`'s `Stack` does.
    pub const fn declared(i: usize) -> FieldId {
        FieldId(i as u32)
    }
}

// ---------------------------------------------------------------------------
// Primitives
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Prim {
    Bool,
    I8,
    I16,
    I32,
    I64,
    I128,
    U8,
    U16,
    U32,
    U64,
    U128,
    F32,
    F64,
    Char,
    Str,
    Template,
}

impl Prim {
    /// This primitive's entry in a table laid out in [`Prim::all`] order.
    pub fn pick<T: Copy>(self, table: &[T; 16]) -> T {
        let [bool, i8, i16, i32, i64, i128, u8, u16, u32, u64, u128, f32, f64, char, str, template] =
            *table;
        match self {
            Prim::Bool => bool,
            Prim::I8 => i8,
            Prim::I16 => i16,
            Prim::I32 => i32,
            Prim::I64 => i64,
            Prim::I128 => i128,
            Prim::U8 => u8,
            Prim::U16 => u16,
            Prim::U32 => u32,
            Prim::U64 => u64,
            Prim::U128 => u128,
            Prim::F32 => f32,
            Prim::F64 => f64,
            Prim::Char => char,
            Prim::Str => str,
            Prim::Template => template,
        }
    }

    /// The type constructor every `Tables` holds this primitive at.
    pub fn con(self) -> TyConId {
        TyConId(self as u32)
    }

    /// The primitive [`Prim::name`] spells `name`. One `match` rather than a
    /// scan of [`Prim::all`], since every named type a signature writes asks.
    pub fn named(name: &str) -> Option<Prim> {
        Some(match name {
            "Bool" => Prim::Bool,
            "I8" => Prim::I8,
            "I16" => Prim::I16,
            "I32" => Prim::I32,
            "I64" => Prim::I64,
            "I128" => Prim::I128,
            "U8" => Prim::U8,
            "U16" => Prim::U16,
            "U32" => Prim::U32,
            "U64" => Prim::U64,
            "U128" => Prim::U128,
            "F32" => Prim::F32,
            "F64" => Prim::F64,
            "Char" => Prim::Char,
            "Str" => Prim::Str,
            "Template" => Prim::Template,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Prim::Bool => "Bool",
            Prim::I8 => "I8",
            Prim::I16 => "I16",
            Prim::I32 => "I32",
            Prim::I64 => "I64",
            Prim::I128 => "I128",
            Prim::U8 => "U8",
            Prim::U16 => "U16",
            Prim::U32 => "U32",
            Prim::U64 => "U64",
            Prim::U128 => "U128",
            Prim::F32 => "F32",
            Prim::F64 => "F64",
            Prim::Char => "Char",
            Prim::Str => "Str",
            Prim::Template => "Template",
        }
    }

    pub fn is_integer(self) -> bool {
        matches!(
            self,
            Prim::I8
                | Prim::I16
                | Prim::I32
                | Prim::I64
                | Prim::I128
                | Prim::U8
                | Prim::U16
                | Prim::U32
                | Prim::U64
                | Prim::U128
        )
    }

    pub fn is_signed(self) -> bool {
        matches!(
            self,
            Prim::I8 | Prim::I16 | Prim::I32 | Prim::I64 | Prim::I128
        )
    }

    pub fn is_float(self) -> bool {
        matches!(self, Prim::F32 | Prim::F64)
    }

    pub fn bits(self) -> u32 {
        match self {
            Prim::I8 | Prim::U8 => 8,
            Prim::I16 | Prim::U16 => 16,
            Prim::I32 | Prim::U32 | Prim::F32 => 32,
            Prim::I64 | Prim::U64 | Prim::F64 => 64,
            Prim::I128 | Prim::U128 => 128,
            _ => 0,
        }
    }

    /// Whether this type is a JavaScript `BigInt` rather than a `number`.
    ///
    /// A double holds every integer up to 2^53 exactly, so every width up to
    /// 32 bits is a `number` and loses nothing. The four wider ones are
    /// `BigInt`s, which are exact at the type's own width — `Int` is `I64` and
    /// a nanosecond timestamp is past 2^53 today, and `I128` was never
    /// representable at all (.notes/resolved-questions.md).
    pub fn is_bigint(self) -> bool {
        self.is_integer() && self.bits() >= 64
    }

    /// Inclusive range of representable integers.
    pub fn int_range(self) -> Option<(i128, u128)> {
        self.as_int().map(IntPrim::range)
    }

    /// This primitive as an integer, where it is one.
    pub fn as_int(self) -> Option<IntPrim> {
        Some(match self {
            Prim::I8 => IntPrim::I8,
            Prim::I16 => IntPrim::I16,
            Prim::I32 => IntPrim::I32,
            Prim::I64 => IntPrim::I64,
            Prim::I128 => IntPrim::I128,
            Prim::U8 => IntPrim::U8,
            Prim::U16 => IntPrim::U16,
            Prim::U32 => IntPrim::U32,
            Prim::U64 => IntPrim::U64,
            Prim::U128 => IntPrim::U128,
            _ => return None,
        })
    }

    /// This primitive as a [`Scalar`], where it is one: everything but the
    /// two string types.
    pub fn scalar(self) -> Option<Scalar> {
        Some(match self {
            Prim::Bool => Scalar::Bool,
            Prim::I8 => Scalar::I8,
            Prim::I16 => Scalar::I16,
            Prim::I32 => Scalar::I32,
            Prim::I64 => Scalar::I64,
            Prim::I128 => Scalar::I128,
            Prim::U8 => Scalar::U8,
            Prim::U16 => Scalar::U16,
            Prim::U32 => Scalar::U32,
            Prim::U64 => Scalar::U64,
            Prim::U128 => Scalar::U128,
            Prim::F32 => Scalar::F32,
            Prim::F64 => Scalar::F64,
            Prim::Char => Scalar::Char,
            Prim::Str | Prim::Template => return None,
        })
    }

    pub fn all() -> &'static [Prim; 16] {
        &[
            Prim::Bool,
            Prim::I8,
            Prim::I16,
            Prim::I32,
            Prim::I64,
            Prim::I128,
            Prim::U8,
            Prim::U16,
            Prim::U32,
            Prim::U64,
            Prim::U128,
            Prim::F32,
            Prim::F64,
            Prim::Char,
            Prim::Str,
            Prim::Template,
        ]
    }
}

/// The primitives a value of which is one machine number: every [`Prim`] but
/// `Str` and `Template`. A unary operator is at one of these, and so is every
/// `number.<T>` operation, so a backend reading one has no string case.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Scalar {
    Bool,
    I8,
    I16,
    I32,
    I64,
    I128,
    U8,
    U16,
    U32,
    U64,
    U128,
    F32,
    F64,
    Char,
}

impl Scalar {
    pub fn prim(self) -> Prim {
        match self {
            Scalar::Bool => Prim::Bool,
            Scalar::I8 => Prim::I8,
            Scalar::I16 => Prim::I16,
            Scalar::I32 => Prim::I32,
            Scalar::I64 => Prim::I64,
            Scalar::I128 => Prim::I128,
            Scalar::U8 => Prim::U8,
            Scalar::U16 => Prim::U16,
            Scalar::U32 => Prim::U32,
            Scalar::U64 => Prim::U64,
            Scalar::U128 => Prim::U128,
            Scalar::F32 => Prim::F32,
            Scalar::F64 => Prim::F64,
            Scalar::Char => Prim::Char,
        }
    }

    pub fn name(self) -> &'static str {
        self.prim().name()
    }

    pub fn is_signed(self) -> bool {
        self.prim().is_signed()
    }

    pub fn is_float(self) -> bool {
        self.prim().is_float()
    }

    pub fn bits(self) -> u32 {
        self.prim().bits()
    }
}

/// The integer primitives, which are the ones with a range.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum IntPrim {
    I8,
    I16,
    I32,
    I64,
    I128,
    U8,
    U16,
    U32,
    U64,
    U128,
}

impl IntPrim {
    pub fn prim(self) -> Prim {
        match self {
            IntPrim::I8 => Prim::I8,
            IntPrim::I16 => Prim::I16,
            IntPrim::I32 => Prim::I32,
            IntPrim::I64 => Prim::I64,
            IntPrim::I128 => Prim::I128,
            IntPrim::U8 => Prim::U8,
            IntPrim::U16 => Prim::U16,
            IntPrim::U32 => Prim::U32,
            IntPrim::U64 => Prim::U64,
            IntPrim::U128 => Prim::U128,
        }
    }

    pub fn scalar(self) -> Scalar {
        match self {
            IntPrim::I8 => Scalar::I8,
            IntPrim::I16 => Scalar::I16,
            IntPrim::I32 => Scalar::I32,
            IntPrim::I64 => Scalar::I64,
            IntPrim::I128 => Scalar::I128,
            IntPrim::U8 => Scalar::U8,
            IntPrim::U16 => Scalar::U16,
            IntPrim::U32 => Scalar::U32,
            IntPrim::U64 => Scalar::U64,
            IntPrim::U128 => Scalar::U128,
        }
    }

    pub fn bits(self) -> u32 {
        self.prim().bits()
    }

    pub fn is_signed(self) -> bool {
        self.prim().is_signed()
    }

    /// Inclusive range of representable integers.
    pub fn range(self) -> (i128, u128) {
        match self {
            IntPrim::I8 => (i8::MIN as i128, i8::MAX as u128),
            IntPrim::I16 => (i16::MIN as i128, i16::MAX as u128),
            IntPrim::I32 => (i32::MIN as i128, i32::MAX as u128),
            IntPrim::I64 => (i64::MIN as i128, i64::MAX as u128),
            IntPrim::I128 => (i128::MIN, i128::MAX as u128),
            IntPrim::U8 => (0, u8::MAX as u128),
            IntPrim::U16 => (0, u16::MAX as u128),
            IntPrim::U32 => (0, u32::MAX as u128),
            IntPrim::U64 => (0, u64::MAX as u128),
            IntPrim::U128 => (0, u128::MAX),
        }
    }
}

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

// A type is interned: `Ty` is a reference into one process-wide table, and
// `TyKind` is what one is. `semantics::intern` says why.
pub use crate::compiler::semantics::intern::{Ty, TyKind, TyKindIn};

/// What a numeric literal is constrained to before anything pins it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NumClass {
    Int,
    Float,
}

impl NumClass {
    /// The type a literal of this class takes when nothing pins it, in the
    /// everyday spelling (SPEC 5.1.1).
    pub fn default_name(self) -> &'static str {
        match self {
            NumClass::Int => "Int",
            NumClass::Float => "Float",
        }
    }

    /// How an unpinned literal prints inside a type: in angle brackets, like
    /// `<unknown>`, because no program writes it.
    pub fn placeholder(self) -> &'static str {
        match self {
            NumClass::Int => "<integer>",
            NumClass::Float => "<float>",
        }
    }

    /// How a note names the literal itself, where the sentence is about the
    /// syntax rather than the type it stands for.
    pub fn literal_phrase(self) -> &'static str {
        match self {
            NumClass::Int => "an integer literal",
            NumClass::Float => "a float literal",
        }
    }
}

// ---------------------------------------------------------------------------
// Declarations
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct FieldInfo {
    pub name: String,
    pub ty: Ty,
    pub exported: bool,
    pub ghost: bool,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct VariantInfo {
    pub name: String,
    pub fields: FieldList,
    /// A record-like variant is matched and built by field name; a tuple-like
    /// one by position.
    pub record: bool,
    /// Copied from the enum. A variant has no visibility of its own.
    pub exported: bool,
    pub span: Span,
    /// The variant as written, in the tree of the enum's module.
    pub decl: tree::Variant,
}

#[derive(Clone, Debug)]
pub enum TyDef {
    Prim(Prim),
    Struct { fields: FieldList, form: StructForm },
    Enum { variants: Variants },
}

/// Which of the two struct declarations a struct has.
#[derive(Clone, Debug)]
pub enum StructForm {
    /// `struct S { a: T }`, built with a struct literal.
    Record,
    /// `struct S(T)`, whose name is its constructor.
    Tuple(TupleDecl),
}

/// A tuple struct's generics and fields as written, in the tree of the
/// struct's module.
#[derive(Clone, Copy, Debug)]
pub struct TupleDecl {
    pub generics: List<tree::GenericParam>,
    pub fields: List<tree::TupleField>,
}

impl StructForm {
    pub fn is_record(&self) -> bool {
        matches!(self, StructForm::Record)
    }
}

pub type Variants = Dense<VariantId, VariantInfo>;

/// A struct's or a variant's fields, in declaration order.
pub type FieldList = Dense<FieldId, FieldInfo>;

/// What a type that is not an enum has.
static NO_VARIANTS: Variants = Dense::new();

/// What a type that is not a struct has.
static NO_FIELDS: FieldList = Dense::new();

#[derive(Clone, Debug)]
pub struct TyCon {
    pub name: String,
    /// The one module that declares it. A type has exactly one defining
    /// module, which is what makes method resolution a lookup.
    pub module: ModuleId,
    pub generics: Vec<GenericInfo>,
    pub def: TyDef,
    pub exported: bool,
    pub span: Span,
    /// Whether its body's closer is missing, or for an enum a variant or a
    /// payload's, so that which fields or variants it has is the parser's
    /// guess. Nothing reports a field or variant a use names that it lacks,
    /// or one it has that a use leaves out: the closer is the one error.
    pub cut_short: bool,
    /// Whether an `impl` for it, or a trait one implements, is missing its
    /// `}`, so that which methods it has is the parser's guess. Nothing
    /// reports a method a call names that it lacks.
    pub methods_cut_short: bool,
    /// Whether this struct declares at least one `invariant (...)` clause.
    pub has_invariant: bool,
}

impl TyCon {
    pub fn arity(&self) -> usize {
        self.generics.len()
    }

    pub fn variants(&self) -> &Variants {
        match &self.def {
            TyDef::Enum { variants } => variants,
            _ => &NO_VARIANTS,
        }
    }

    pub fn variant(&self, id: VariantId) -> &VariantInfo {
        self.variants().get(id)
    }

    pub fn fields(&self) -> &FieldList {
        match &self.def {
            TyDef::Struct { fields, .. } => fields,
            _ => &NO_FIELDS,
        }
    }

    pub fn variant_index(&self, name: &str) -> Option<VariantId> {
        self.variants().position(|v| v.name == name)
    }

    pub fn field_index(&self, name: &str) -> Option<FieldId> {
        self.fields().position(|f| f.name == name)
    }
}

#[derive(Clone, Debug)]
pub struct GenericInfo {
    pub name: String,
    /// Traits the argument type must satisfy. Multiple bounds join with `+`.
    pub bounds: Vec<TraitId>,
    pub span: Span,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ParamRole {
    SelfParam,
    Ctx,
    Normal,
}

#[derive(Clone, Debug)]
pub struct ParamInfo {
    pub name: String,
    pub ty: Ty,
    pub role: ParamRole,
    pub span: Span,
}

/// A list as an `Arc<[T]>`, allocating nothing for an empty one: most
/// functions have no generics.
pub fn shared<T>(v: Vec<T>) -> std::sync::Arc<[T]> {
    if v.is_empty() {
        std::sync::Arc::default()
    } else {
        v.into()
    }
}

#[derive(Clone, Debug)]
pub struct FnInfo {
    pub name: String,
    pub module: ModuleId,
    /// Shared, so checking the body holds them without copying them out of
    /// the tables it is about to borrow mutably. Built with [`shared`].
    pub generics: std::sync::Arc<[GenericInfo]>,
    pub params: Vec<ParamInfo>,
    pub ret: Ty,
    pub exported: bool,
    pub span: Span,
    /// `Some` when this is a method: the head constructor of its `self` type.
    pub self_ty: Option<TyConId>,
    /// `Some` when this is a method written in an `impl`: the head's type,
    /// which `Self` names in the method's body as it does in its signature.
    pub head: Option<Ty>,
    /// `Some` when this function is a trait method supplied by an `impl`.
    pub impl_of: Option<(TraitId, MethodId)>,
    /// Index of the AST item this came from, for the checker to find the body.
    pub ast: AstRef,
    /// Backed by the runtime rather than by Buri source. Only the embedded
    /// standard library declares these.
    pub intrinsic: bool,
    /// Whether the declaration carries any contract clauses (`requires`,
    /// `ensures`, `recurses`, `terminates`).
    pub has_contracts: bool,
    /// Whether the declaration carries at least one `requires` precondition.
    pub has_requires: bool,
    /// Whether this declaration is a proof-only `lemma` (erased from runtime code).
    pub is_lemma: bool,
}

/// Where a declaration's syntax lives.
///
/// This was a struct of three numbers carrying two independent sentinels:
/// `module == u32::MAX` meant "no syntax at all" and `sub == u32::MAX` meant
/// "not a method". They were decoded by hand at every use, `item: 0` on the
/// `NONE` value was indistinguishable from a genuine first item, and a
/// declaration with no syntax but a real `subtract` was representable.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AstRef {
    /// Declared by the toolchain rather than by any source: the primitives,
    /// their methods, and the constructors generated for `context`.
    Builtin,
    /// A top-level item, by its index in its module.
    Item { module: ModuleId, item: u32 },
    /// A method inside an `impl`: the impl's item index, and the method's
    /// index within it.
    Method {
        module: ModuleId,
        item: u32,
        sub: u32,
    },
}

impl AstRef {
    /// The module and item index, for anything that has syntax.
    pub fn item(self) -> Option<(ModuleId, u32)> {
        match self {
            AstRef::Builtin => None,
            AstRef::Item { module, item } | AstRef::Method { module, item, .. } => {
                Some((module, item))
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct TraitInfo {
    pub name: String,
    pub module: ModuleId,
    pub generics: Vec<GenericInfo>,
    pub methods: Dense<MethodId, TraitMethod>,
    /// Declared with `effect`. Its implementors are effect-carrying, and so
    /// may be passed only as `self` or `ctx` (SPEC 10.1).
    pub is_effect: bool,
    pub exported: bool,
    pub span: Span,
    /// Whether its body's `}` is missing, so that which methods it declares
    /// is the parser's guess. Nothing reports a method an `impl` supplies
    /// that it lacks, one an `impl` leaves out, or one a call through it
    /// names.
    pub cut_short: bool,
}

impl TraitInfo {
    pub fn method_index(&self, name: &str) -> Option<MethodId> {
        self.methods.position(|m| m.name == name)
    }
}

/// Whether a trait is one a program may only ever `derive`.
///
/// `core/json`'s two are: what a derived encoder stands for is the type's
/// shape, so a hand-written one would be obeyed where the type is encoded on
/// its own and ignored where a type holding it is. `semantics::resolve`
/// rejects the `impl`; this is here so that no diagnostic elsewhere offers
/// writing one as the fix.
pub fn is_derive_only(trait_name: &str) -> bool {
    matches!(trait_name, "ToJson" | "FromJson" | "Flags" | "Index")
}

/// The most fields a `derive Flags` type may have: one bit each, in a `U64`.
pub const FLAGS_MAX: usize = 64;

/// "add `derive T for X;` in that type's own module, or write `impl ...`" —
/// minus the half that is not available.
pub fn conformance_fix(trait_name: &str, shown: &str) -> String {
    if is_derive_only(trait_name) {
        format!("add `derive {trait_name} for {shown};` in that type's own module")
    } else if !crate::compiler::semantics::resolve::DERIVABLE.contains(&trait_name) {
        format!("write `impl {trait_name} for {shown} {{ ... }}` in that type's own module")
    } else {
        format!(
            "add `derive {trait_name} for {shown};` in that type's own module, or write \
             `impl {trait_name} for {shown} {{ ... }}` there"
        )
    }
}

/// The fix for a toolchain type that lacks a trait. Only the toolchain can add
/// one, so the fix points at the page that says what to use instead.
pub fn toolchain_conformance_fix(trait_name: &str, shown: &str, home: &str) -> String {
    format!(
        "`{shown}` comes from `{home}`, which leaves out `{trait_name}`: `buri docs {home}` \
         says what to use instead"
    )
}

#[derive(Clone, Debug)]
pub struct TraitMethod {
    pub name: String,
    pub generics: Vec<GenericInfo>,
    pub params: Vec<ParamInfo>,
    pub ret: Ty,
    pub span: Span,
}

/// What an `impl` supplies.
///
/// A `derive`d implementation has no methods at all and must never be indexed;
/// a hand-written one has exactly one slot per trait method. Both facts used
/// to be carried by a `derived: bool` sitting beside a `Vec<FnId>` that padded
/// its gaps with `FnId(u32::MAX)` — a sentinel decoded 200 lines away in
/// another module, and an out-of-bounds index into the function table for
/// anyone who forgot.
#[derive(Clone, Debug)]
pub enum ImplBody {
    /// Generated by `derive`: the implementation is the fold over the type's
    /// components, so there is no function to call.
    Derived,
    /// Written by hand. One slot per trait method, in the trait's declaration
    /// order; `None` where the `impl` did not supply one, which is always
    /// already diagnosed.
    Written(Dense<MethodId, Option<FnId>>),
}

#[derive(Clone, Debug)]
pub struct ImplInfo {
    pub trait_id: TraitId,
    pub self_con: TyConId,
    /// The type written after `for`, elaborated in the `impl`'s own generic
    /// scope: `ReadOnly<C>` is `Con(ReadOnly, [Param(0)])`, `Pair<Int, Str>` is
    /// `Con(Pair, [Int, Str])`. `self_con` is only its head, which is all
    /// method lookup needs — but monomorphization has to read the `impl`'s
    /// generics *back off* a concrete receiver, and matching this against that
    /// receiver is the only thing that says which argument stands for which
    /// parameter. Without it the recovery is positional arithmetic that is
    /// right by coincidence.
    pub head: Ty,
    /// The `impl`'s own type parameters, which `head` is written in. Their
    /// bounds are the `impl`'s condition: `impl<C: Stdout> Stdout for
    /// Scoped<C>` makes `Scoped<C>` a `Stdout` exactly where `C` is one.
    /// Empty for a `derive`, whose condition is its components instead.
    pub generics: Vec<GenericInfo>,
    pub body: ImplBody,
    pub span: Span,
}

impl ImplInfo {
    pub fn is_derived(&self) -> bool {
        matches!(self.body, ImplBody::Derived)
    }

    /// The function supplying one trait method, by its slot in the trait's
    /// declaration order. `None` for a derived impl, or a method the `impl`
    /// failed to supply — two cases the caller has to handle identically
    /// anyway.
    pub fn method(&self, slot: MethodId) -> Option<FnId> {
        match &self.body {
            ImplBody::Derived => None,
            ImplBody::Written(ms) => *ms.get(slot),
        }
    }
}

/// A `context` declaration. It takes no parameters and is constructed by
/// calling it, so each use gets a fresh one.
#[derive(Clone, Debug)]
pub struct ContextDeclInfo {
    pub name: String,
    pub module: ModuleId,
    pub exported: bool,
    /// What checking the declaration produced, or `None` before it has been
    /// checked and where checking failed.
    ///
    /// The generated type and its constructor were two separate `Option`s,
    /// which made `(None, Some)` representable — and reachable, because a body
    /// that did not evaluate to a context still got a constructor. One field
    /// makes the two agree by construction.
    pub checked: Option<CheckedContext>,
    pub span: Span,
    /// The declaration's index among `module`'s items.
    pub item: u32,
    /// The declaration's bindings, in `module`'s tree.
    pub body: crate::parsing::flat::CtxBodyId,
    /// The whole declaration, where a body that is not a context is reported.
    pub decl_span: Span,
}

/// A `context` declaration once checked.
#[derive(Clone, Copy, Debug)]
pub struct CheckedContext {
    /// The generated type: exactly the effects bound, and nothing else.
    pub ty: CtxTypeId,
    /// The nullary function that builds a fresh one. The parentheses in
    /// a test context are not decoration: a test's `FileSystem` and its captured
    /// `Stdout` accumulate what the test does to them, so two tests sharing
    /// one value would share its state.
    pub ctor: FnId,
}

#[derive(Clone, Debug)]
pub struct ConstInfo {
    pub name: String,
    pub module: ModuleId,
    pub ty: Ty,
    pub exported: bool,
    /// Whether static verification needs to inspect this constant's initializer.
    pub needs_verify: bool,
    pub span: Span,
    /// The `let`'s index among `module`'s items.
    pub item: u32,
    /// The `let`'s value, in `module`'s tree.
    pub value: crate::parsing::flat::ExprId,
}

/// The generated type of a context value: exactly the effects bound, and
/// nothing else.
#[derive(Clone, Debug, Default)]
pub struct CtxType {
    /// Effect trait -> the type of the value implementing it, in the order the
    /// bindings were written (a spread's bindings first). Each binding is a
    /// field of the context's layout, under its id here.
    pub bindings: Dense<FieldId, (TraitId, Ty)>,
}

impl CtxType {
    pub fn get(&self, t: TraitId) -> Option<&Ty> {
        self.bindings
            .iter()
            .find(|(id, _)| *id == t)
            .map(|(_, ty)| ty)
    }

    /// The binding of `t`: its field, and the type of the value implementing
    /// it.
    pub fn binding(&self, t: TraitId) -> Option<(FieldId, Ty)> {
        self.bindings
            .entries()
            .find(|(_, (id, _))| *id == t)
            .map(|(field, (_, ty))| (field, *ty))
    }

    pub fn has(&self, t: TraitId) -> bool {
        self.bindings.iter().any(|(id, _)| *id == t)
    }

    /// The effects of a narrowed context ([`Tables::add_narrowed_contexts`]):
    /// one whose bindings are effects in ascending order, the `i`th held at
    /// type parameter `i`.
    pub fn narrowed(&self) -> Option<Vec<TraitId>> {
        let shaped = (self.bindings.iter().zip(0..)).all(|((_, ty), i)| *ty == Ty::param(i));
        let effects: Vec<TraitId> = self.bindings.iter().map(|(t, _)| *t).collect();
        (shaped && effects.is_sorted_by(|a, b| a < b)).then_some(effects)
    }
}

// ---------------------------------------------------------------------------
// The nominal tables
// ---------------------------------------------------------------------------

/// A type's member names, for [`Tables::index_members`]. A type's members are
/// its variants or its fields, never both.
#[derive(Clone)]
enum Members {
    Variants(HashMap<String, VariantId>),
    Fields(HashMap<String, FieldId>),
}

/// First wins, so that a duplicate name resolves to the same member the scan
/// finds. `resolve` reports the duplicate separately.
fn first_wins<'a, V>(members: impl Iterator<Item = (&'a String, V)>) -> HashMap<String, V> {
    let mut map = HashMap::default();
    for (name, member) in members {
        map.entry(name.clone()).or_insert(member);
    }
    map
}

#[derive(Clone)]
pub struct Tables {
    pub tycons: Table<TyConId, TyCon>,
    pub fns: Table<FnId, FnInfo>,
    pub traits: Table<TraitId, TraitInfo>,
    pub consts: Table<ConstId, ConstInfo>,
    pub ctx_types: Table<CtxTypeId, CtxType>,
    /// Exactly one candidate per `(trait, type)`. Coherence, orphan rules, and
    /// instance search are not restricted here — they are unrepresentable.
    pub impls: LayeredMap<(TraitId, TyConId), ImplInfo>,
    /// The traits each type implements, ascending.
    ///
    /// `resolve_method` asks "which traits does this type implement?" on every
    /// method call that is not already in the method table, and answering it
    /// by walking `impls` made resolving one method cost as much as the whole
    /// compilation declares, the standard library included. The effect
    /// predicates ask "does this type implement *any* effect?" once per
    /// type-constructor node they walk, and read the answer here too: one
    /// lookup and a scan of a short list, where asking `impls` once per effect
    /// was two hash probes for each of the standard library's twenty-odd
    /// effects. `add_impl` is the only way a conformance comes into
    /// existence, so this cannot fall out of step, and the list is kept sorted
    /// where the scan sorted afterwards, so the answer is the same one.
    traits_by_con: IdMap<TyConId, Vec<TraitId>>,
    /// `defining type -> method name -> function`. Methods supplied by an
    /// `impl` live in the same namespace and are found here too, so an `impl`
    /// introduces no second resolution path.
    ///
    /// Nested rather than keyed by `(TyConId, String)`: a tuple key cannot be
    /// borrowed, so every lookup — one per method call in the program — had to
    /// allocate a `String` to ask. The inner map's key is `Borrow<str>`, and
    /// the outer one is `Copy`.
    methods: IdMap<TyConId, HashMap<String, FnId>>,
    /// `[T]` has no type constructor of its own; its defining module is
    /// `core/list`.
    pub array_methods: LayeredMap<String, FnId>,
    pub ctx_decls: Table<ContextDeclId, ContextDeclInfo>,
    /// Each primitive's type, by `Prim` discriminant, which is also its
    /// `TyConId`: `Tables::default` adds them first, in `Prim::all()` order.
    prims: [Ty; 16],
    /// `member name -> position` for the types whose variant or field list is
    /// long enough that `TyCon::variant_index`'s scan is the cost of checking
    /// them. One `match` arm per variant means one scan per arm, so an enum
    /// with N variants was N²/2 string comparisons before any pattern was
    /// looked at.
    ///
    /// A side table rather than a member of `TyCon`, because a `TyCon` is
    /// built by several phases and finished by `elaborate_signatures`; here
    /// there is one place that fills it, `index_members`, and a type whose
    /// index was never built falls back to the scan rather than answering
    /// wrongly. Sparse: only the types past the threshold have an entry.
    member_index: IdMap<TyConId, Box<Members>>,
    /// Per type constructor, per type parameter: whether *holding* a value of
    /// that constructor can hand you the argument at that position. See
    /// `compute_variance`.
    ///
    /// Empty until `compute_variance` runs, and `provides` answers `true` for
    /// anything it has no row for — so a question asked before the fixpoint is
    /// settled gets the conservative answer rather than a wrong one, and a
    /// type constructor minted afterwards is treated as holding everything.
    variance: Layered<Vec<bool>>,
    /// What a later stage worked out from these tables: see [`Tables::later`].
    later: Later,
}

/// The answers later stages keep against a [`Tables`], for as long as the
/// tables live: one per type that asks, and room for three.
#[derive(Default)]
struct Later([std::sync::OnceLock<Box<dyn std::any::Any + Send + Sync>>; 3]);

impl Clone for Later {
    /// Empty, because a clone can be changed afterwards, and an answer about
    /// the original might not hold of it.
    fn clone(&self) -> Later {
        Later::default()
    }
}

/// `compute_variance`'s table while the fixpoint runs: the rows a base
/// settled, then the ones being computed from `from` on.
struct Rows<'a> {
    settled: &'a Layered<Vec<bool>>,
    from: usize,
    table: &'a [Vec<bool>],
}

impl Rows<'_> {
    /// `provides`, against the partial table.
    fn provides(&self, con: usize, k: usize) -> bool {
        let row = match con.checked_sub(self.from) {
            None => self.settled.get(con),
            Some(own) => self.table.get(own),
        };
        row.and_then(|row| row.get(k)).copied().unwrap_or(true)
    }

    /// `pos` from `compute_variance`, against the partial table.
    fn occurs_provided(&self, ty: &Ty, i: usize) -> bool {
        if !ty.has_params() {
            return false;
        }
        match ty.kind() {
            TyKind::Param(j) => *j as usize == i,
            TyKind::Array(e) => self.occurs_provided(e, i),
            TyKind::Tuple(es) => es.iter().any(|e| self.occurs_provided(e, i)),
            TyKind::Fn(_, r) => self.occurs_provided(r, i),
            TyKind::Con(c, args) => args
                .iter()
                .enumerate()
                .any(|(k, a)| self.provides(c.index(), k) && self.occurs_provided(a, i)),
            _ => false,
        }
    }
}

impl Default for Tables {
    /// Tables holding the primitives and nothing else.
    fn default() -> Self {
        let mut t = Tables {
            tycons: Table::new(),
            fns: Table::new(),
            traits: Table::new(),
            consts: Table::new(),
            ctx_types: Table::new(),
            impls: LayeredMap::default(),
            traits_by_con: IdMap::default(),
            methods: IdMap::default(),
            array_methods: LayeredMap::default(),
            ctx_decls: Table::new(),
            prims: Prim::all().map(|p| Ty::con(p.con(), [])),
            member_index: IdMap::default(),
            variance: Layered::default(),
            later: Later::default(),
        };
        // The primitives live in a synthetic module so that every table entry
        // has an owner, but their *defining* modules — where their methods are
        // declared — are the `core/*` ones of SPEC 6.7.3.
        for p in Prim::all() {
            t.add_tycon(TyCon {
                name: p.name().to_string(),
                module: ModuleId::PRIMITIVES,
                generics: Vec::new(),
                def: TyDef::Prim(*p),
                exported: true,
                span: Span::NONE,
                cut_short: false,
                methods_cut_short: false,
                has_invariant: false,
            });
        }
        t
    }
}

impl Tables {
    pub fn tycon(&self, id: TyConId) -> &TyCon {
        self.tycons.get(id)
    }

    /// Whether this is `Option`, the one type the backend gives a
    /// representation of its own.
    ///
    /// Identified by shape as well as by name, so that a user type called
    /// `Option` — which the language permits, in another module — is not
    /// mistaken for it. `Infer::is_known_option` asks the *nominal* question
    /// against the id the prelude registered; the two are not interchangeable.
    pub fn is_option(&self, id: TyConId) -> bool {
        let t = self.tycon(id);
        t.name == "Option"
            && t.generics.len() == 1
            && matches!(&t.def, TyDef::Enum { variants }
                if matches!(variants.as_slice(), [some, none]
                    if some.name == "Some"
                        && some.fields.len() == 1
                        && none.name == "None"
                        && none.fields.is_empty()))
    }

    /// `T`, when `ty` is `Option<T>`.
    pub fn option_payload(&self, ty: &Ty) -> Option<&'static Ty> {
        match ty.kind() {
            TyKind::Con(id, args) if self.is_option(*id) => args.first(),
            _ => None,
        }
    }

    /// Whether a value of this type can itself be `None`, and so cannot be
    /// told apart from one by being `undefined`. Only these need the boxed
    /// form (`$some`/`$val`).
    pub fn is_option_ty(&self, ty: &Ty) -> bool {
        matches!(ty.kind(), TyKind::Con(id, _) if self.is_option(*id))
    }

    pub fn fn_info(&self, id: FnId) -> &FnInfo {
        self.fns.get(id)
    }

    pub fn trait_(&self, id: TraitId) -> &TraitInfo {
        self.traits.get(id)
    }

    pub fn const_(&self, id: ConstId) -> &ConstInfo {
        self.consts.get(id)
    }

    pub fn ctx_type(&self, id: CtxTypeId) -> &CtxType {
        self.ctx_types.get(id)
    }

    /// Shares every entry, so that [`Tables::layer`] can hand them to
    /// analyses without copying them. What `resolve::Base` keeps.
    pub fn freeze(&mut self) {
        self.tycons.freeze();
        self.fns.freeze();
        self.traits.freeze();
        self.consts.freeze();
        self.ctx_types.freeze();
        self.impls.freeze();
        self.traits_by_con.freeze();
        self.methods.freeze();
        self.array_methods.freeze();
        self.ctx_decls.freeze();
        self.member_index.freeze();
        self.variance.freeze();
    }

    /// Tables that read every entry of these and add their own after them:
    /// where an analysis resuming from a base starts.
    pub fn layer(&self) -> Tables {
        Tables {
            tycons: self.tycons.layer(),
            fns: self.fns.layer(),
            traits: self.traits.layer(),
            consts: self.consts.layer(),
            ctx_types: self.ctx_types.layer(),
            impls: self.impls.layer(),
            traits_by_con: self.traits_by_con.layer(),
            methods: self.methods.layer(),
            array_methods: self.array_methods.layer(),
            ctx_decls: self.ctx_decls.layer(),
            prims: self.prims,
            member_index: self.member_index.layer(),
            variance: self.variance.layer(),
            later: Later::default(),
        }
    }

    /// The one value of type `T` kept with these tables, made the first time
    /// it's asked for.
    ///
    /// For a memo a later stage fills from these tables, such as the build's
    /// codegen keys of units it has lowered, which are valid for as long as
    /// the tables are and no longer. A clone or a layer starts empty. Three
    /// types ask for it: the build's unit keys, the stencil backend's glue and
    /// monomorphization's facts about erasable type parameters.
    ///
    /// Each type takes the first slot that is empty or already its own, so two
    /// types asking at once on two threads end up in one slot each.
    pub fn later<T: std::any::Any + Send + Sync + Default>(&self) -> &T {
        use crate::diagnostics::Invariant as _;
        self.later
            .0
            .iter()
            .find_map(|slot| slot.get_or_init(|| Box::new(T::default())).downcast_ref())
            .or_ice("`Tables::later` was asked for more types than it has room for")
    }

    /// The same entries, for the phases that fill them in. Ids come from the
    /// `add_*` methods below, so the index is always in range.
    pub fn tycon_mut(&mut self, id: TyConId) -> &mut TyCon {
        self.tycons.get_mut(id)
    }

    pub fn fn_info_mut(&mut self, id: FnId) -> &mut FnInfo {
        self.fns.get_mut(id)
    }

    pub fn trait_mut(&mut self, id: TraitId) -> &mut TraitInfo {
        self.traits.get_mut(id)
    }

    pub fn const_mut(&mut self, id: ConstId) -> &mut ConstInfo {
        self.consts.get_mut(id)
    }

    pub fn ctx_decl_mut(&mut self, id: ContextDeclId) -> &mut ContextDeclInfo {
        self.ctx_decls.get_mut(id)
    }

    pub fn add_tycon(&mut self, c: TyCon) -> TyConId {
        self.tycons.push(c)
    }

    /// Builds `id`'s member-name index, once its `def` is settled. Below the
    /// threshold the scan is faster than the hash, so nothing is stored and
    /// the lookups below fall back to it.
    pub fn index_members(&mut self, id: TyConId) {
        /// A list shorter than this is quicker to walk than to hash.
        const THRESHOLD: usize = 8;

        let members = match &self.tycon(id).def {
            TyDef::Enum { variants } if variants.len() >= THRESHOLD => {
                Members::Variants(first_wins(variants.entries().map(|(i, v)| (&v.name, i))))
            }
            TyDef::Struct { fields, .. } if fields.len() >= THRESHOLD => {
                Members::Fields(first_wins(fields.entries().map(|(i, f)| (&f.name, i))))
            }
            _ => return,
        };
        self.member_index.insert(id, Box::new(members));
    }

    /// The position of a variant in `id`'s variant list.
    pub fn variant_index(&self, id: TyConId, name: &str) -> Option<VariantId> {
        match self.member_index.get(&id).map(Box::as_ref) {
            Some(Members::Variants(map)) => map.get(name).copied(),
            _ => self.tycon(id).variant_index(name),
        }
    }

    /// The position of a field in `id`'s field list.
    pub fn field_index(&self, id: TyConId, name: &str) -> Option<FieldId> {
        match self.member_index.get(&id).map(Box::as_ref) {
            Some(Members::Fields(map)) => map.get(name).copied(),
            _ => self.tycon(id).field_index(name),
        }
    }

    /// `con` applied to its own parameters — `Option<T>` for `Option`. This is
    /// the `impl` head of a `derive`, which names a type constructor rather
    /// than an instantiation of one, and of a builtin conformance, which is
    /// registered against a primitive that takes no arguments at all.
    pub fn generic_head(&self, con: TyConId) -> Ty {
        let arity = self.tycon(con).generics.len();
        Ty::con(con, (0..arity).map(|i| Ty::param(i as u32)))
    }

    /// Records a conformance. Each (trait, type) is recorded once: `resolve`
    /// refuses a second `impl` or `derive` before it gets here, and the
    /// built-in ones are registered once each.
    pub fn add_impl(&mut self, info: ImplInfo) {
        let list = self.traits_by_con.get_or_default(info.self_con);
        let at = list.partition_point(|t| *t < info.trait_id);
        list.insert(at, info.trait_id);
        self.impls.insert((info.trait_id, info.self_con), info);
    }

    /// The method `name` on `con`, whether declared there or supplied by an
    /// `impl`.
    pub fn method(&self, con: TyConId, name: &str) -> Option<FnId> {
        self.methods.get(&con)?.get(name).copied()
    }

    /// Records a method, unless `con` already has one by that name. Returns
    /// whether it was recorded.
    pub fn add_method(&mut self, con: TyConId, name: &str, f: FnId) -> bool {
        if self.method(con, name).is_some() {
            return false;
        }
        self.methods.get_or_default(con).insert(name.to_owned(), f);
        true
    }

    /// Every method `con` has, by name: for the "did you mean" a failed
    /// lookup offers, and for completion. Unordered, and `nearest` is
    /// order-independent.
    pub fn methods_of(&self, con: TyConId) -> impl Iterator<Item = (&str, FnId)> {
        self.methods
            .get(&con)
            .into_iter()
            .flat_map(|m| m.iter().map(|(name, f)| (name.as_str(), *f)))
    }

    /// The traits `con` implements, ascending.
    pub fn traits_of_con(&self, con: TyConId) -> &[TraitId] {
        self.traits_by_con.get(&con).map_or(&[][..], Vec::as_slice)
    }

    pub fn add_fn(&mut self, f: FnInfo) -> FnId {
        self.fns.push(f)
    }

    pub fn add_trait(&mut self, t: TraitInfo) -> TraitId {
        self.traits.push(t)
    }

    /// Whether this type constructor implements any effect.
    ///
    /// Answered from the conformances, which are filled in by registration —
    /// so every caller must run after it. That is why rule 26 is checked in a
    /// pass of its own (`Checker::check_ctx_rules`) rather than while
    /// signatures are elaborated: asked earlier, this returned `false` for
    /// every concrete effect implementor and a function taking one as an
    /// ordinary parameter was admitted.
    /// Whether the constructor itself implements an effect, so a value of it
    /// *is* a capability.
    ///
    /// Public because `middle::monomorphize` records the answer on
    /// `middle::monomorphize::Shapes` for the passes that
    /// hold a `Program` and no `Tables` — `middle::rc` asks it of a callee's
    /// type, and `middle::native` takes no `Tables`.
    pub fn con_carries_effect(&self, con: TyConId) -> bool {
        self.traits_of_con(con)
            .iter()
            .any(|t| self.trait_(*t).is_effect)
    }

    /// The first concrete constructor in `ty` that implements an effect,
    /// together with the effect it implements.
    ///
    /// `is_effect_carrying` answers yes or no; this answers *why*, for the
    /// case where the type mentions no bound anywhere and a reader would
    /// otherwise have nothing to look at. Walks the same positions the
    /// predicate does, so it never names a constructor the predicate did not
    /// count.
    pub fn effect_implementor(&self, ty: &Ty) -> Option<(TyConId, TraitId)> {
        match ty.kind() {
            TyKind::Con(id, args) => {
                let own = self
                    .traits_of_con(*id)
                    .iter()
                    .find(|t| self.trait_(**t).is_effect);
                if let Some(t) = own {
                    return Some((*id, *t));
                }
                args.iter().enumerate().find_map(|(k, a)| {
                    if self.provides(*id, k) {
                        self.effect_implementor(a)
                    } else {
                        None
                    }
                })
            }
            TyKind::Array(e) => self.effect_implementor(e),
            TyKind::Tuple(es) => es.iter().find_map(|e| self.effect_implementor(e)),
            TyKind::Fn(_, r) => self.effect_implementor(r),
            _ => None,
        }
    }

    /// Whether holding a `con<...>` can hand you its `i`th type argument.
    ///
    /// `true` for anything the fixpoint has no answer for, which is the
    /// conservative direction: the predicates below use this to *stop*
    /// descending, so a missing row costs precision and never soundness.
    pub fn provides(&self, con: TyConId, i: usize) -> bool {
        match self.variance.get(con.index()) {
            Some(row) => row.get(i).copied().unwrap_or(true),
            None => true,
        }
    }

    /// Computes `provides` for every type constructor, once the type bodies
    /// are elaborated and before anything asks.
    ///
    /// The rule is one line — a constructor provides its `i`th argument when
    /// some field it stores does:
    ///
    /// ```text
    /// provides(con, i)      =  ∃ field f of con . pos(f.ty, i)
    /// pos(Param(j), i)      =  j == i
    /// pos(Array(e), i)      =  pos(e, i)
    /// pos(Tuple(es), i)     =  ∃ e . pos(e, i)
    /// pos(Fn(_, r), i)      =  pos(r, i)                       // params dropped
    /// pos(Con(c, as), i)    =  ∃ k . provides(c, k) ∧ pos(as[k], i)
    /// ```
    ///
    /// Dropping a function type's parameters is the same rule the `Ty::Fn` arm
    /// of `is_effect_carrying` already rests on, generalised from the one
    /// built-in constructor that has a contravariant position to every
    /// user-declared one: holding a `fn(C, Event) => ()` never hands you a
    /// `C`, because to get one out you would have to supply it first. So an
    /// `enum Node<C> { Btn(fn(C, Event) => ()), Group([Node<C>]) }` provides
    /// no `C`, and `fn mount<C: Ui>(ctx: C, root: Node<C>)` is a function with
    /// one context rather than two.
    ///
    /// Monotone from all-false, so this is the *least* fixpoint: a parameter
    /// is provided only if some finite chain of fields hands it over. That is
    /// what makes a recursive type answer honestly — `Group([Node<C>])` needs
    /// `provides(Node, 0)` to already be true to make it true, so it stays
    /// false — and it is why the loop terminates: each pass only ever sets a
    /// bit, and there are finitely many.
    ///
    /// Over-approximating is safe in both users below: an extra `true` only
    /// makes them say "effect-carrying" more often, which is the direction
    /// that rejects programs rather than admitting them.
    pub fn compute_variance(&mut self) {
        // The rows a base settled stay as they are: its types can't hold one
        // declared after them, so nothing this run adds can change them.
        let settled = self.variance.base_len();
        let mut table: Vec<Vec<bool>> = self
            .tycons
            .iter()
            .skip(settled)
            .map(|c| vec![false; c.generics.len()])
            .collect();
        loop {
            let rows = Rows {
                settled: &self.variance,
                from: settled,
                table: &table,
            };
            let next: Vec<Vec<bool>> = table
                .iter()
                .zip(self.tycons.iter().skip(settled))
                .map(|(row, con)| {
                    // A struct has fields and no variants; an enum the reverse.
                    // Both accessors answer `&[]` for the other shape, so this
                    // is every type a value of `con` can hold.
                    let stored = con
                        .fields()
                        .iter()
                        .chain(con.variants().iter().flat_map(|v| v.fields.iter()));
                    (0..)
                        .zip(row)
                        .map(|(i, &bit)| {
                            bit || stored.clone().any(|f| rows.occurs_provided(&f.ty, i))
                        })
                        .collect()
                })
                .collect();
            if next == table {
                break;
            }
            table = next;
        }
        self.variance.set_own(table);
    }

    pub fn add_const(&mut self, c: ConstInfo) -> ConstId {
        self.consts.push(c)
    }

    pub fn ctx_decl(&self, id: ContextDeclId) -> &ContextDeclInfo {
        self.ctx_decls.get(id)
    }

    pub fn add_ctx_decl(&mut self, c: ContextDeclInfo) -> ContextDeclId {
        self.ctx_decls.push(c)
    }

    pub fn add_ctx_type(&mut self, c: CtxType) -> CtxTypeId {
        self.ctx_types.push(c)
    }

    /// One context for each set of effects a type parameter is bounded by and
    /// nothing else: it binds those effects in ascending order, each held at
    /// a type parameter of its own ([`CtxType::narrowed`]).
    ///
    /// A function generic over its caller's context sees only the effects its
    /// bound names. `monomorphize` instantiates it at this context, read at
    /// the caller's implementations of those effects, so callers whose
    /// contexts bind other effects as well share one body
    /// (`monomorphize/narrow.rs`).
    pub fn add_narrowed_contexts(&mut self) {
        let mut have: crate::hash::Set<Vec<TraitId>> = self
            .ctx_types
            .iter()
            .filter_map(CtxType::narrowed)
            .collect();
        let mut wanted = Vec::new();
        for f in self.fns.iter() {
            for g in f.generics.iter() {
                if g.bounds.is_empty() || !g.bounds.iter().all(|b| self.trait_(*b).is_effect) {
                    continue;
                }
                let mut effects = g.bounds.clone();
                effects.sort_unstable();
                effects.dedup();
                if !have.contains(&effects) {
                    have.insert(effects.clone());
                    wanted.push(effects);
                }
            }
        }
        for effects in wanted {
            let bindings = effects.iter().enumerate();
            self.add_ctx_type(CtxType {
                bindings: bindings.map(|(i, t)| (*t, Ty::param(i as u32))).collect(),
            });
        }
    }

    /// The type of a `context { ... }` expression: the one an earlier context
    /// with the same bindings already has, or a new one.
    ///
    /// Two contexts that bind the same effects to the same implementing types
    /// are one type. They have the same layout and resolve
    /// every effect call to the same method, so nothing can tell a value of
    /// one from a value of the other — and a value built under one (a reader
    /// generic over `C`) is usable under the other, which is what a test that
    /// swaps in a fresh double partway through needs. A literal's bindings
    /// arrive sorted by effect, so the order they were written in doesn't count.
    ///
    /// A binding still holding an inference variable or a generic parameter
    /// keeps the context its own type: either is local to one body, so an
    /// equal-looking one in another body need not be the same type.
    pub fn intern_ctx_type(&mut self, c: CtxType) -> CtxTypeId {
        let closed = c
            .bindings
            .iter()
            .all(|(_, ty)| !ty.has_vars() && !ty.has_params());
        if closed {
            let same = self
                .ctx_types
                .entries()
                .find(|(_, other)| other.bindings == c.bindings);
            if let Some((at, _)) = same {
                return at;
            }
        }
        self.add_ctx_type(c)
    }

    pub fn prim_id(&self, p: Prim) -> TyConId {
        p.con()
    }

    pub fn prim(&self, p: Prim) -> Ty {
        p.pick(&self.prims)
    }

    /// The word a `derive Flags` struct is stored in: the smallest unsigned
    /// integer with a bit per field. `None` for every other type. Asked only of
    /// a program the checker accepted.
    ///
    /// Field `i` of `n` is bit `n - 1 - i`, so the first field is the most
    /// significant and comparing the words is a plain struct's derived order.
    pub fn flags_word(&self, con: TyConId) -> Option<Prim> {
        let TyDef::Struct { fields, .. } = &self.tycon(con).def else {
            return None;
        };
        if self.tycon(con).has_invariant || fields.is_empty() || fields.len() > FLAGS_MAX {
            return None;
        }
        // `Flags` is derive-only, and a derive with a field that isn't a
        // `Bool` is refused, which stops the build before anything asks.
        self.traits_of_con(con)
            .iter()
            .find(|t| self.trait_(**t).name == "Flags")?;
        Some(match fields.len() {
            0..=8 => Prim::U8,
            9..=16 => Prim::U16,
            17..=32 => Prim::U32,
            _ => Prim::U64,
        })
    }

    /// The unsigned integer a `derive Index` struct wraps, which is its
    /// position. `None` for every other type, and for one whose `derive` was
    /// refused.
    pub fn index_prim(&self, con: TyConId) -> Option<Prim> {
        let field = match &self.tycon(con).def {
            TyDef::Struct {
                fields,
                form: StructForm::Tuple(_),
            } => fields.as_slice().first().filter(|_| fields.len() == 1)?,
            _ => return None,
        };
        self.traits_of_con(con).iter().find(|t| {
            self.trait_(**t).name == "Index"
                && self.impls.get(&(**t, con)).is_some_and(|i| i.is_derived())
        })?;
        self.as_prim(&field.ty)
            .filter(|p| matches!(p, Prim::U8 | Prim::U16 | Prim::U32 | Prim::U64))
    }

    /// [`Tables::flags_word`] of a type's head.
    pub fn flags_word_of(&self, ty: &Ty) -> Option<Prim> {
        match ty.kind() {
            TyKind::Con(id, _) => self.flags_word(*id),
            _ => None,
        }
    }

    pub fn as_prim(&self, ty: &Ty) -> Option<Prim> {
        match ty.kind() {
            TyKind::Con(id, _) => match self.tycon(*id).def {
                TyDef::Prim(p) => Some(p),
                _ => None,
            },
            _ => None,
        }
    }

    /// A type is effect-carrying if it is a type variable with an effect
    /// bound, or any type that can *hand one over* — so a struct that stores a
    /// context is effect-carrying too (SPEC 10.2).
    ///
    /// "Can hand one over" rather than "mentions one": a type argument counts
    /// only where the constructor `provides` it. `Node<C>`, whose `C` appears
    /// only as a handler's parameter, is data even when `C: Ui`, for the same
    /// reason `fn(C, A) => B` is.
    #[inline]
    pub fn is_effect_carrying(&self, ty: &Ty, generics: &[GenericInfo]) -> bool {
        if crate::profile::counts_work() {
            return self.effect_carrying_counted(ty, generics);
        }
        self.carries_effect(ty, generics, &mut ())
    }

    /// [`Tables::is_effect_carrying`] under the profile, which counts the
    /// types it asks. Out of line, so an ask without the profile carries only
    /// the flag's load.
    #[cold]
    #[inline(never)]
    fn effect_carrying_counted(&self, ty: &Ty, generics: &[GenericInfo]) -> bool {
        let mut walked = 0;
        let carrying = self.carries_effect(ty, generics, &mut walked);
        crate::profile::work(crate::profile::Work::EffectTypesWalked, walked);
        carrying
    }

    /// [`Tables::is_effect_carrying`], tallying the types it asks into
    /// `walked`. A build without the profile tallies into `()`, so its walk
    /// counts nothing at all.
    fn carries_effect<T: Tally>(&self, ty: &Ty, generics: &[GenericInfo], walked: &mut T) -> bool {
        walked.tally();
        match ty.kind() {
            TyKind::Param(i) => generics
                .get(*i as usize)
                .is_some_and(|g| g.bounds.iter().any(|b| self.trait_(*b).is_effect)),
            TyKind::Ctx(..) => true,
            TyKind::Con(id, args) => {
                self.con_carries_effect(*id)
                    || args.iter().enumerate().any(|(k, a)| {
                        self.provides(*id, k) && self.carries_effect(a, generics, walked)
                    })
            }
            TyKind::Array(e) => self.carries_effect(e, generics, walked),
            TyKind::Tuple(es) => es.iter().any(|e| self.carries_effect(e, generics, walked)),
            // Only the result counts. A function that *accepts* a context is
            // not one that *carries* one — `fn(C, A) => B` is exactly the
            // shape `list.mapCtx` takes, and SPEC 10.6 mandates it. A
            // function that *returns* a context does carry it.
            TyKind::Fn(_, r) => self.carries_effect(r, generics, walked),
            _ => false,
        }
    }

    /// Whether a value of this type *could* carry an effect under some
    /// instantiation of the enclosing signature's generics.
    ///
    /// `is_effect_carrying` answers the question a *signature* asks: does this
    /// type, as written, mention an effect? That is the right question for the
    /// `ctx` rule, and the wrong one for the capture rule, because a generic
    /// body is checked once and polymorphically (guides/compile-speed.md) — so
    /// at the point the capture rule runs, `T` is opaque and nothing rules out
    /// `T := C` for a context type `C`. A predicate that answers "no" for `T`
    /// is not an inductive invariant:
    ///
    /// ```text
    /// fn wrap<T>(x: T, f: fn(T) => ()): fn() => () { fn() => f(x) }
    /// ```
    ///
    /// Every step there is sanctioned by `is_effect_carrying` and the
    /// composition smuggles a capability into a closure whose type mentions no
    /// effect at all. So the capture rule asks this question instead, and an
    /// unbounded type parameter answers "yes".
    ///
    /// One kind of parameter escapes: one carrying an **ordinary trait**
    /// bound. A type is either part of the world or part of your data
    /// (SPEC 10.1), and `Infer::satisfies_seen` enforces that at every
    /// instantiation — an effect-carrying type satisfies no ordinary bound —
    /// so `T: Equal` cannot be a context and `xs.any(fn(x) => x == needle)` stays
    /// legal. A parameter bounded only by effects has no such guarantee, and
    /// `is_effect_carrying` has already answered `true` for it anyway.
    ///
    /// A **function type** answers `false` outright, where `is_effect_carrying`
    /// looks at its result. The two are asking different questions. The `ctx`
    /// rule asks what a type *says*, and `fn() => C` says "hands out a
    /// context", so it must arrive as `ctx`. The capture rule asks what a
    /// value *holds*, and a closure holds exactly what it captured — which is
    /// what this rule checks. So the answer for closures is inductive rather
    /// than structural: no closure holds a capability, because no closure was
    /// allowed to capture one, and a context cannot be constructed inside a
    /// lambda (SPEC 11.3). That is what keeps `fn compose<A, B, C>(f: fn(A) =>
    /// B, g: fn(B) => C): fn(A) => C` legal.
    ///
    /// A **type argument** the constructor does not `provide` answers `false`
    /// here too, and for a stronger reason than above: this rule asks what a
    /// value holds, and a `struct Signal<T>(Int)` holds no `T` at all under
    /// any instantiation. A `Prop<T>` — which stores one — still answers
    /// `true`, so an ordinary bound is still the way to capture that.
    ///
    /// Everything else is the shape of `is_effect_carrying`, and is asked only
    /// of a type that predicate refused. It walks the same positions, so a
    /// constructor that implements an effect itself never reaches here.
    #[inline]
    pub fn may_carry_effect(&self, ty: &Ty, generics: &[GenericInfo]) -> bool {
        if crate::profile::counts_work() {
            return self.may_carry_counted(ty, generics);
        }
        self.may_carry(ty, generics, &mut ())
    }

    /// [`Tables::may_carry_effect`] under the profile, out of line as
    /// [`Tables::effect_carrying_counted`] is.
    #[cold]
    #[inline(never)]
    fn may_carry_counted(&self, ty: &Ty, generics: &[GenericInfo]) -> bool {
        let mut walked = 0;
        let may = self.may_carry(ty, generics, &mut walked);
        crate::profile::work(crate::profile::Work::EffectTypesWalked, walked);
        may
    }

    /// [`Tables::may_carry_effect`], tallying the types it asks into `walked`
    /// as [`Tables::carries_effect`] does.
    fn may_carry<T: Tally>(&self, ty: &Ty, generics: &[GenericInfo], walked: &mut T) -> bool {
        walked.tally();
        match ty.kind() {
            TyKind::Param(i) => match generics.get(*i as usize) {
                Some(g) => !g.bounds.iter().any(|b| !self.trait_(*b).is_effect),
                None => true,
            },
            TyKind::Ctx(..) => true,
            TyKind::Con(id, args) => args
                .iter()
                .enumerate()
                .any(|(k, a)| self.provides(*id, k) && self.may_carry(a, generics, walked)),
            TyKind::Array(e) => self.may_carry(e, generics, walked),
            TyKind::Tuple(es) => es.iter().any(|e| self.may_carry(e, generics, walked)),
            // Spelled out rather than folded into the catch-all, because this
            // is the one place the two predicates deliberately disagree.
            TyKind::Fn(..) => false,
            _ => false,
        }
    }
}

// ---------------------------------------------------------------------------
// Unification
// ---------------------------------------------------------------------------

/// The substitution for one function body. Local, because top-level signatures
/// are mandatory and no inference crosses a function boundary.
/// `Clone` because a question can be asked of a substitution without being
/// asked *of* it: working out which parameter a call left out tries an
/// alignment on a copy, so a reading that does not hold leaves nothing behind.
#[derive(Clone)]
pub struct Subst<L = ()> {
    vars: Vec<Var<L>>,
    /// Where the body being checked starts in `vars`. Earlier bodies' variables
    /// stay, so every id `mint` handed out keeps indexing its own entry.
    start: usize,
    /// Each integer literal, with the integer type its variable settled at.
    settled: Vec<(L, IntPrim)>,
}

impl<L> Default for Subst<L> {
    fn default() -> Self {
        Subst {
            vars: Vec::new(),
            start: 0,
            settled: Vec::new(),
        }
    }
}

#[derive(Clone)]
struct Var<L> {
    ty: Option<Ty>,
    class: Option<Class<L>>,
    /// The span the variable was created at, for defaulting diagnostics.
    span: Span,
    /// Whether the variable met `Error`, which unifies without binding it: a
    /// failed name or expression already reported is why nothing knows it.
    met_error: bool,
}

/// What a numeric literal's variable is constrained to. An integer one carries
/// the literals waiting for the integer type it settles at.
#[derive(Clone)]
enum Class<L> {
    Int(Vec<L>),
    Float,
}

impl<L> Class<L> {
    fn num(&self) -> NumClass {
        match self {
            Class::Int(_) => NumClass::Int,
            Class::Float => NumClass::Float,
        }
    }
}

impl<L> Var<L> {
    /// The literals waiting on this variable, which a binding passes on.
    fn take_lits(&mut self) -> Vec<L> {
        match &mut self.class {
            Some(Class::Int(lits)) => std::mem::take(lits),
            _ => Vec::new(),
        }
    }
}

impl<L> Subst<L> {
    /// Starts the next body. Its defaulting passes see only its own variables.
    pub fn clear(&mut self) {
        self.start = self.vars.len();
        self.settled.clear();
    }

    pub fn fresh(&mut self, span: Span) -> Ty {
        self.mint(None, span)
    }

    /// A numeric literal gets a fresh variable constrained to the integer
    /// types or the float types; ordinary unification then decides
    /// (SPEC 5.1.1). An integer literal waits on its variable until that
    /// settles at an integer type, and [`Subst::settled`] then holds it.
    pub fn fresh_int(&mut self, lit: L, span: Span) -> Ty {
        self.mint(Some(Class::Int(vec![lit])), span)
    }

    pub fn fresh_float(&mut self, span: Span) -> Ty {
        self.mint(Some(Class::Float), span)
    }

    fn mint(&mut self, class: Option<Class<L>>, span: Span) -> Ty {
        let id = TyVarId(self.vars.len() as u32);
        self.vars.push(Var {
            ty: None,
            class,
            span,
            met_error: false,
        });
        Ty::var(id)
    }

    #[expect(
        clippy::indexing_slicing,
        reason = "only `mint` makes a TyVarId, at the length it then grows past, and nothing shrinks `vars`"
    )]
    fn var(&self, id: TyVarId) -> &Var<L> {
        &self.vars[id.index()]
    }

    #[expect(
        clippy::indexing_slicing,
        reason = "only `mint` makes a TyVarId, at the length it then grows past, and nothing shrinks `vars`"
    )]
    fn var_mut(&mut self, id: TyVarId) -> &mut Var<L> {
        &mut self.vars[id.index()]
    }

    /// The integer literals waiting on this variable.
    pub fn literals_of(&self, id: TyVarId) -> &[L] {
        match &self.var(id).class {
            Some(Class::Int(lits)) => lits,
            _ => &[],
        }
    }

    pub fn class_of(&self, id: TyVarId) -> Option<NumClass> {
        self.var(id).class.as_ref().map(Class::num)
    }

    /// Every integer literal of this body whose variable has settled, with
    /// the integer type it settled at. After `default_numerics`, that is all
    /// of them.
    pub fn settled(&mut self) -> &mut Vec<(L, IntPrim)> {
        &mut self.settled
    }

    pub fn span_of(&self, id: TyVarId) -> Span {
        self.var(id).span
    }

    pub fn get(&self, id: TyVarId) -> Option<Ty> {
        self.var(id).ty
    }

    fn set(&mut self, id: TyVarId, ty: Ty) {
        let met_error = self.var(id).met_error;
        if let TyKind::Var(other) = ty.kind() {
            self.var_mut(*other).met_error |= met_error;
        }
        self.var_mut(id).ty = Some(ty);
    }

    /// Whether `t` is a variable nothing has bound because it met `Error`:
    /// what doesn't know its type was already reported where it failed.
    pub fn met_error(&self, t: &Ty) -> bool {
        matches!(self.shallow(t).kind(), TyKind::Var(id) if self.var(*id).met_error)
    }

    /// This body's variables.
    fn own_vars(&mut self) -> impl Iterator<Item = &mut Var<L>> {
        self.vars.iter_mut().skip(self.start)
    }

    /// Follows bound variables until the head is not one.
    ///
    /// The chain always ends: `bind` runs the occurs check first, so no
    /// variable is ever bound to a chain that leads back to it.
    pub fn shallow(&self, ty: &Ty) -> Ty {
        let mut cur = *ty;
        while let TyKind::Var(id) = cur.kind() {
            match self.get(*id) {
                Some(next) => cur = next,
                None => break,
            }
        }
        cur
    }

    /// Applies the substitution everywhere.
    ///
    /// A type with no variable in it is its own answer, and the interner
    /// knows that without walking it, so this costs nothing on the types
    /// most nodes have.
    pub fn resolve(&self, ty: &Ty) -> Ty {
        if !ty.has_vars() {
            return *ty;
        }
        let ty = self.shallow(ty);
        if !ty.has_vars() {
            return ty;
        }
        match ty.kind() {
            TyKind::Con(id, args) => Ty::con(*id, args.iter().map(|a| self.resolve(a))),
            TyKind::Array(e) => Ty::array(self.resolve(e)),
            TyKind::Tuple(es) => Ty::tuple(es.iter().map(|e| self.resolve(e))),
            TyKind::Fn(ps, r) => Ty::func(ps.iter().map(|p| self.resolve(p)), self.resolve(r)),
            _ => ty,
        }
    }

    /// [`Subst::resolve`], where `ty` stands.
    pub fn resolve_in_place(&self, ty: &mut Ty) {
        *ty = self.resolve(ty);
    }

    pub(crate) fn occurs(&self, id: TyVarId, ty: &Ty) -> bool {
        if !ty.has_vars() {
            return false;
        }
        match self.shallow(ty).kind() {
            TyKind::Var(v) => *v == id,
            TyKind::Con(_, args) => args.iter().any(|a| self.occurs(id, a)),
            TyKind::Array(e) => self.occurs(id, e),
            TyKind::Tuple(es) => es.iter().any(|e| self.occurs(id, e)),
            TyKind::Fn(ps, r) => ps.iter().any(|p| self.occurs(id, p)) || self.occurs(id, r),
            _ => false,
        }
    }

    /// Structural unification. `Error` unifies with anything, so one mistake
    /// does not cascade into ten.
    pub fn unify(&mut self, tables: &Tables, a: &Ty, b: &Ty) -> Result<(), (Ty, Ty)> {
        let a = self.shallow(a);
        let b = self.shallow(b);
        // One shape is one interned type, so two equal types are decided by
        // looking: whatever is inside them unifies with itself and binds
        // nothing. Most unification in a real program is two primitives or a
        // variable against itself.
        if a == b {
            return Ok(());
        }
        match (a.kind(), b.kind()) {
            (TyKind::Error, TyKind::Var(id)) | (TyKind::Var(id), TyKind::Error) => {
                self.var_mut(*id).met_error = true;
                Ok(())
            }
            (TyKind::Error, _) | (_, TyKind::Error) => Ok(()),
            (TyKind::Var(x), _) => self.bind(tables, *x, &b),
            // `bind` answers a refusal variable first; this side's variable is
            // `b`, so the pair is turned back to the order it was asked in.
            (_, TyKind::Var(y)) => self.bind(tables, *y, &a).map_err(|(v, t)| (t, v)),
            (TyKind::Con(x, xs), TyKind::Con(y, ys)) if x == y => {
                for (p, q) in xs.iter().zip(ys.iter()) {
                    self.unify(tables, p, q)?;
                }
                Ok(())
            }
            (TyKind::Array(x), TyKind::Array(y)) => self.unify(tables, x, y),
            (TyKind::Tuple(xs), TyKind::Tuple(ys)) if xs.len() == ys.len() => {
                for (p, q) in xs.iter().zip(ys.iter()) {
                    self.unify(tables, p, q)?;
                }
                Ok(())
            }
            (TyKind::Fn(xs, xr), TyKind::Fn(ys, yr)) if xs.len() == ys.len() => {
                for (p, q) in xs.iter().zip(ys.iter()) {
                    self.unify(tables, p, q)?;
                }
                self.unify(tables, xr, yr)
            }
            // Two contexts built apart, where a binding's type was still being
            // inferred, are one type once their bindings agree.
            (TyKind::Ctx(x, xs), TyKind::Ctx(y, ys)) if xs.is_empty() && ys.is_empty() => {
                let (xb, yb) = (&tables.ctx_type(*x).bindings, &tables.ctx_type(*y).bindings);
                let open = xb.iter().chain(yb).any(|(_, t)| t.has_vars());
                let same_effects =
                    xb.len() == yb.len() && xb.iter().zip(yb).all(|((p, _), (q, _))| p == q);
                if !open || !same_effects {
                    return Err((a, b));
                }
                for ((_, p), (_, q)) in xb.iter().zip(yb) {
                    self.unify(tables, p, q).map_err(|_| (a, b))?;
                }
                Ok(())
            }
            _ => Err((a, b)),
        }
    }

    fn bind(&mut self, tables: &Tables, id: TyVarId, ty: &Ty) -> Result<(), (Ty, Ty)> {
        if self.occurs(id, ty) {
            return Err((Ty::var(id), *ty));
        }
        // A literal's class travels with it: binding an integer-class variable
        // to a float type is what makes `let x: F64 = 1` an error rather than
        // a silent promotion.
        if let Some(class) = self.class_of(id) {
            let resolved = self.shallow(ty);
            match resolved.kind() {
                &TyKind::Var(other) => {
                    if self
                        .class_of(other)
                        .is_some_and(|existing| existing != class)
                    {
                        return Err((Ty::var(id), *ty));
                    }
                    let lits = self.var_mut(id).take_lits();
                    match &mut self.var_mut(other).class {
                        Some(Class::Int(waiting)) => waiting.extend(lits),
                        slot => {
                            *slot = Some(match class {
                                NumClass::Int => Class::Int(lits),
                                NumClass::Float => Class::Float,
                            })
                        }
                    }
                }
                _ => match class {
                    NumClass::Int => {
                        let Some(p) = tables.as_prim(&resolved).and_then(Prim::as_int) else {
                            return Err((Ty::var(id), *ty));
                        };
                        let lits = self.var_mut(id).take_lits();
                        self.settled.extend(lits.into_iter().map(|lit| (lit, p)));
                    }
                    NumClass::Float => {
                        if !tables.as_prim(&resolved).is_some_and(Prim::is_float) {
                            return Err((Ty::var(id), *ty));
                        }
                    }
                },
            }
        }
        self.set(id, *ty);
        Ok(())
    }

    /// Only if nothing constrains a literal does the default apply — `Int` for
    /// integer literals, `Float` for float literals (SPEC 5.1.1).
    pub fn default_numerics(&mut self, tables: &Tables) {
        for var in self.vars.iter_mut().skip(self.start) {
            if var.ty.is_some() {
                continue;
            }
            match &mut var.class {
                Some(Class::Int(lits)) => {
                    var.ty = Some(tables.prim(Prim::I64));
                    let lits = std::mem::take(lits);
                    self.settled
                        .extend(lits.into_iter().map(|lit| (lit, IntPrim::I64)));
                }
                Some(Class::Float) => var.ty = Some(tables.prim(Prim::F64)),
                None => {}
            }
        }
    }

    /// Every variable still unbound once a body has been checked stands for a
    /// type nothing in the body constrains, and becomes `()`.
    ///
    /// Inference is local to one body (guides/compile-speed.md), so a variable
    /// left unbound at the end of one is unbound for good: no later body can
    /// narrow it, and no signature carries it outwards. A compiler must still
    /// name a type for it, and `()` is the one with a single value and no
    /// structure — which is what a value the body never inspects has.
    ///
    /// This costs no representation. `middle::layout` already gives `Ty::Var`
    /// and `Ty::Unit` the same zero layout, so the artifact is the one that was
    /// emitted before; what changes is that `monomorphize::descriptor` can
    /// describe the type — `Desc::Unit` rather than `Desc::Opaque` — so
    /// `middle::derives` can generate the structural operations over it.
    /// `assert.some(Option.None)` is the shape that noticed: nothing constrains
    /// the payload, so a native failure report had no `Show` to call and
    /// printed neither side.
    ///
    /// Called after every check a body's diagnostics come from, so that a
    /// variable no constraint reached is *reported* as unresolved exactly where
    /// it was before and only *represented* differently.
    pub fn default_unconstrained(&mut self) {
        for var in self.own_vars() {
            if var.ty.is_none() {
                var.ty = Some(Ty::UNIT);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The types inside a type
// ---------------------------------------------------------------------------

/// The fields of a struct, tuple or context, as types, in declaration order.
///
/// The same walk `middle::layout` does, which is why the offsets in a `Layout`
/// line up with this list index for index. It exists because a layout answers
/// *where* a field is and not *what* it is, and every reference-counting and
/// descriptor walk needs both.
///
/// It lives here rather than in a backend because it reads nothing but these
/// tables: three backends asking the same question of the same table is one
/// question.
pub fn field_types(tables: &Tables, ty: &Ty) -> Vec<Ty> {
    worked_out(match ty.kind() {
        TyKind::Tuple(elements) => elements.to_vec(),
        TyKind::Ctx(id, args) => tables
            .ctx_type(*id)
            .bindings
            .iter()
            .map(|(_, t)| substitute(t, args, None))
            .collect(),
        TyKind::Con(id, args) => match &tables.tycon(*id).def {
            TyDef::Struct { fields, .. } => fields
                .iter()
                .map(|f| {
                    if f.ghost {
                        Ty::UNIT
                    } else {
                        substitute(&f.ty, args, None)
                    }
                })
                .collect(),
            TyDef::Prim(_) | TyDef::Enum { .. } => Vec::new(),
        },
        _ => Vec::new(),
    })
}

/// Counts the field types a list holds toward the profile, and returns it.
fn worked_out(tys: Vec<Ty>) -> Vec<Ty> {
    crate::profile::work(crate::profile::Work::FieldTypesWorkedOut, tys.len());
    tys
}

/// A tuple's elements, under field ids of their own, the way a struct's
/// fields have theirs: `t.1` reads the second.
pub fn tuple_fields(elements: &[Ty]) -> Dense<FieldId, Ty> {
    elements.iter().copied().collect()
}

/// One variant's fields, as types, in declaration order.
pub fn variant_types(tables: &Tables, ty: &Ty, variant: usize) -> Vec<Ty> {
    let (id, args) = match ty.kind() {
        TyKind::Con(id, args) => (*id, args),
        _ => return Vec::new(),
    };
    worked_out(match tables.tycon(id).variants().as_slice().get(variant) {
        Some(v) => v
            .fields
            .iter()
            .map(|f| substitute(&f.ty, args, None))
            .collect(),
        None => Vec::new(),
    })
}

/// Every trait a type constructor is known to satisfy, by name.
///
/// Reads the real impl table rather than a list, so it cannot drift from what
/// was registered — which is what both callers want it for: one reports the
/// set in a diagnostic, the other asserts `I64`'s is maximal among the
/// integers.
pub fn traits_of(tables: &Tables, con: TyConId) -> std::collections::BTreeSet<String> {
    tables
        .impls
        .keys()
        .filter(|(_, c)| *c == con)
        .map(|(t, _)| tables.trait_(*t).name.clone())
        .collect()
}

/// A `Result<T, E>`: what `Ok` and `Err` carry. Where they sit is
/// [`VariantId::OK`] and [`VariantId::ERR`].
#[derive(Clone, Copy, Debug)]
pub struct ResultShape {
    /// `T`, which `Ok` carries.
    pub t: Ty,
    /// `E`, which `Err` carries.
    pub e: Ty,
}

/// The [`ResultShape`] of `core/result`'s `Result` applied to `args`.
///
/// `T` and `E` are the arguments, substituted the way `middle::layout`
/// substitutes the variants' fields, so the two can't disagree.
pub fn result_shape(args: &[Ty]) -> ResultShape {
    ResultShape {
        t: substitute(&Ty::param(0), args, None),
        e: substitute(&Ty::param(1), args, None),
    }
}

// ---------------------------------------------------------------------------
// Substituting generic parameters
// ---------------------------------------------------------------------------

/// Replaces `Param(i)` with `args[i]`, and `Self` with `self_ty`.
///
/// A type with neither in it is returned as it is, which the interner
/// answers without walking it.
pub fn substitute(ty: &Ty, args: &[Ty], self_ty: Option<&Ty>) -> Ty {
    if !ty.has_params() {
        return *ty;
    }
    match ty.kind() {
        TyKind::Param(i) => args.get(*i as usize).copied().unwrap_or(Ty::ERROR),
        TyKind::SelfTy => self_ty.copied().unwrap_or(Ty::SELF),
        TyKind::Con(id, xs) => Ty::con(*id, xs.iter().map(|x| substitute(x, args, self_ty))),
        TyKind::Array(e) => Ty::array(substitute(e, args, self_ty)),
        TyKind::Tuple(es) => Ty::tuple(es.iter().map(|e| substitute(e, args, self_ty))),
        TyKind::Fn(ps, r) => Ty::func(
            ps.iter().map(|p| substitute(p, args, self_ty)),
            substitute(r, args, self_ty),
        ),
        TyKind::Ctx(id, xs) => Ty::ctx_at(*id, xs.iter().map(|x| substitute(x, args, self_ty))),
        _ => *ty,
    }
}

// ---------------------------------------------------------------------------
// Printing
// ---------------------------------------------------------------------------

/// What printing a type asks of a substitution, whatever its literals carry.
pub trait Solved {
    fn resolve(&self, ty: &Ty) -> Ty;
    fn class_of(&self, id: TyVarId) -> Option<NumClass>;
}

impl<L> Solved for Subst<L> {
    fn resolve(&self, ty: &Ty) -> Ty {
        Subst::resolve(self, ty)
    }

    fn class_of(&self, id: TyVarId) -> Option<NumClass> {
        Subst::class_of(self, id)
    }
}

/// Renders a type the way a program would write it. Diagnostics print whichever
/// spelling the program used where they can, but the canonical name otherwise.
pub fn show(
    tables: &Tables,
    subst: Option<&dyn Solved>,
    generics: &[GenericInfo],
    ty: &Ty,
) -> String {
    let resolved = match subst {
        Some(s) => s.resolve(ty),
        None => *ty,
    };
    let mut out = String::new();
    write_ty(&mut out, tables, subst, generics, &resolved);
    out
}

/// A signature as a caller has to write it: the name, the generics it binds
/// with their bounds, and every parameter with its type. `self` is written
/// bare, the way a declaration writes it.
///
/// This renders a declaration the toolchain made rather than any source — a
/// primitive's method, a trait method reached through a `derive`.
/// [`crate::formatting::call_signature`] is the same rendering of syntax
/// somebody wrote, and is what a diagnostic prints wherever there is some:
/// only that one can say `Int` where the table says `I64`.
pub fn call_signature(
    tables: &Tables,
    name: &str,
    generics: &[GenericInfo],
    params: &[ParamInfo],
) -> String {
    let mut out = String::from(name);
    if !generics.is_empty() {
        let shown: Vec<String> = generics
            .iter()
            .map(|g| {
                let bounds: Vec<&str> = g
                    .bounds
                    .iter()
                    .map(|b| tables.trait_(*b).name.as_str())
                    .collect();
                // `T`, or `T: A + B`.
                let colon = bounds.first().map_or("", |_| ": ");
                format!("{}{colon}{}", g.name, bounds.join(" + "))
            })
            .collect();
        let _ = write!(out, "<{}>", shown.join(", "));
    }
    out.push('(');
    for (i, p) in params.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        if p.role == ParamRole::SelfParam {
            out.push_str("self");
            continue;
        }
        let _ = write!(out, "{}: {}", p.name, show(tables, None, generics, &p.ty));
    }
    out.push(')');
    out
}

/// How a diagnostic names a type. A literal is named as a literal, so it never
/// reads as the type it defaults to (SPEC 5.1.1); the class also lets the
/// advice tell a literal from a value that already has a type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Spelling {
    Code(String),
    /// A numeric literal nothing has pinned yet.
    Literal(NumClass),
    /// A variable nothing in the body constrains; `finish` makes it `()`.
    Unconstrained,
}

impl Spelling {
    /// The name alone: backticked where it is code, bare where it is prose, so
    /// that a message never quotes a phrase as if it were syntax.
    pub fn quoted(&self) -> String {
        match self {
            Spelling::Code(name) => format!("`{name}`"),
            Spelling::Literal(class) => class.literal_phrase().to_string(),
            Spelling::Unconstrained => "an unknown type".to_string(),
        }
    }

    /// The bare name, for a sentence that punctuates it itself. An unpinned
    /// literal answers with the type it would default to.
    pub fn name(&self) -> &str {
        match self {
            Spelling::Code(name) => name,
            Spelling::Literal(class) => class.default_name(),
            Spelling::Unconstrained => "_",
        }
    }
}

/// The four primitives with an everyday name, as `(sized, everyday)`.
pub const EVERYDAY: [(Prim, &str); 4] = [
    (Prim::I64, "Int"),
    (Prim::F64, "Float"),
    (Prim::U64, "Uint"),
    (Prim::U8, "Byte"),
];

thread_local! {
    /// The module whose spelling of [`EVERYDAY`]'s primitives a diagnostic
    /// follows, set by [`spell_as`], and its [`sized_spellings`] once read.
    /// Null prints every primitive by its sized name, as everything but a
    /// diagnostic does. Most bodies report nothing, so the module is read only
    /// once something is printed.
    static SPELL: std::cell::Cell<(*const tree::Module, Option<u8>)> =
        const { std::cell::Cell::new((std::ptr::null(), None)) };
}

/// Runs `f` printing [`EVERYDAY`]'s primitives the way `module` spells them.
pub fn spell_as<R>(module: &tree::Module, f: impl FnOnce() -> R) -> R {
    struct Restore((*const tree::Module, Option<u8>));
    impl Drop for Restore {
        fn drop(&mut self) {
            SPELL.with(|c| c.set(self.0));
        }
    }
    let _restore = Restore(SPELL.with(|c| c.replace((module, None))));
    f()
}

/// Which of [`EVERYDAY`]'s primitives a module spells by their sized name,
/// one bit each: those it writes by that name and never by its everyday one.
pub fn sized_spellings<'t>(names: impl Iterator<Item = &'t str>) -> u8 {
    let (mut sized, mut everyday) = (0u8, 0u8);
    for name in names {
        for (bit, (p, alias)) in EVERYDAY.iter().enumerate() {
            if name == *alias {
                everyday |= 1 << bit;
            } else if name == p.name() {
                sized |= 1 << bit;
            }
        }
    }
    sized & !everyday
}

/// The name a primitive prints by in a diagnostic: see [`spell_as`].
fn spelled(p: Prim) -> &'static str {
    let Some(bit) = EVERYDAY.iter().position(|(q, _)| *q == p) else {
        return p.name();
    };
    let sized = SPELL.with(|c| {
        let (module, known) = c.get();
        if module.is_null() {
            return None;
        }
        if known.is_some() {
            return known;
        }
        // SAFETY: only `spell_as` sets a non-null pointer, from a reference
        // that lives through the call to `f` it wraps, and it puts the
        // previous value back when that call returns or unwinds. Calls nest on
        // one thread's stack, so a non-null pointer here is one whose `f` is
        // still running.
        let tree = unsafe { &*module };
        let found = sized_spellings(tree.tree.type_heads());
        c.set((module, Some(found)));
        Some(found)
    });
    match (sized, EVERYDAY.get(bit)) {
        (Some(sized), Some((_, alias))) if sized & (1 << bit) == 0 => alias,
        _ => p.name(),
    }
}

/// The sized name for an everyday one, which is what a conversion method is
/// named for: `Int` is `I64`, so its conversion is `.toI64()`.
pub fn sized_name(name: &str) -> &str {
    EVERYDAY
        .iter()
        .find(|(_, alias)| *alias == name)
        .map_or(name, |(p, _)| p.name())
}

/// `a` and `b` as a diagnostic names them, told apart where they print alike.
///
/// Two modules may each declare a `Dice`, and then "expected `Dice`, found
/// `Dice`" says nothing. So when `shown_a` and `shown_b` are the same text,
/// each same-named type is followed by the module that declares it, as
/// `path` spells it. Both strings come quoted and go back quoted.
pub fn told_apart(
    tables: &Tables,
    subst: Option<&dyn Solved>,
    (a, shown_a): (&Ty, String),
    (b, shown_b): (&Ty, String),
    path: impl Fn(ModuleId) -> String,
) -> (String, String) {
    if shown_a != shown_b {
        return (shown_a, shown_b);
    }
    let (mut in_a, mut in_b) = (Vec::new(), Vec::new());
    cons_in(tables, subst, a, &mut in_a);
    cons_in(tables, subst, b, &mut in_b);
    let alike = |own: &[TyConId], other: &[TyConId]| -> Vec<TyConId> {
        own.iter()
            .copied()
            .filter(|x| {
                other
                    .iter()
                    .any(|y| x != y && tables.tycon(*x).name == tables.tycon(*y).name)
            })
            .collect()
    };
    let qualify = |shown: String, cons: Vec<TyConId>| -> String {
        let named: Vec<String> = cons
            .iter()
            .map(|c| {
                let con = tables.tycon(*c);
                format!("`{}` in \"{}\"", con.name, path(con.module))
            })
            .collect();
        match (&cons[..], named.join(", ")) {
            (_, n) if n.is_empty() => shown,
            ([one], n) if shown == format!("`{}`", tables.tycon(*one).name) => n,
            (_, n) => format!("{shown} ({n})"),
        }
    };
    let (for_a, for_b) = (alike(&in_a, &in_b), alike(&in_b, &in_a));
    (qualify(shown_a, for_a), qualify(shown_b, for_b))
}

/// Every type constructor `ty` names, once each, in the order written.
fn cons_in(tables: &Tables, subst: Option<&dyn Solved>, ty: &Ty, out: &mut Vec<TyConId>) {
    let ty = subst.map_or(*ty, |s| s.resolve(ty));
    match ty.kind() {
        TyKind::Con(id, args) => {
            if !out.contains(id) {
                out.push(*id);
            }
            args.iter().for_each(|t| cons_in(tables, subst, t, out));
        }
        TyKind::Array(e) => cons_in(tables, subst, e, out),
        TyKind::Tuple(es) => es.iter().for_each(|t| cons_in(tables, subst, t, out)),
        TyKind::Fn(ps, r) => {
            ps.iter().for_each(|t| cons_in(tables, subst, t, out));
            cons_in(tables, subst, r, out);
        }
        TyKind::Ctx(id, args) => {
            for (_, t) in tables.ctx_type(*id).bindings.iter() {
                cons_in(tables, subst, t, out);
            }
            args.iter().for_each(|t| cons_in(tables, subst, t, out));
        }
        _ => {}
    }
}

/// How a type is named in a diagnostic: the same spelling `show` gives, plus
/// whether it came from a literal. `show` stays the renderer everywhere else.
pub fn show_in_diagnostic<L>(
    tables: &Tables,
    subst: &Subst<L>,
    generics: &[GenericInfo],
    ty: &Ty,
) -> Spelling {
    if let TyKind::Var(id) = subst.shallow(ty).kind() {
        return match subst.class_of(*id) {
            Some(class) => Spelling::Literal(class),
            None => Spelling::Unconstrained,
        };
    }
    Spelling::Code(show(tables, Some(subst), generics, ty))
}

fn write_ty(
    out: &mut String,
    tables: &Tables,
    subst: Option<&dyn Solved>,
    generics: &[GenericInfo],
    ty: &Ty,
) {
    match ty.kind() {
        TyKind::Var(id) => {
            // Nothing has pinned this literal yet, so it prints as what it
            // is rather than as a type the source might also have written. A
            // type nothing has pinned is `_`; its number means nothing to a
            // reader.
            match subst.and_then(|s| s.class_of(*id)) {
                Some(class) => out.push_str(class.placeholder()),
                None => out.push('_'),
            }
        }
        TyKind::Param(i) => match generics.get(*i as usize) {
            Some(g) => out.push_str(&g.name),
            None => {
                let _ = write!(out, "?{i}");
            }
        },
        TyKind::Con(id, args) => {
            match tables.tycon(*id).def {
                TyDef::Prim(p) => out.push_str(spelled(p)),
                _ => out.push_str(&tables.tycon(*id).name),
            }
            if !args.is_empty() {
                out.push('<');
                for (i, a) in args.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    write_ty(out, tables, subst, generics, a);
                }
                out.push('>');
            }
        }
        TyKind::Array(e) => {
            out.push('[');
            write_ty(out, tables, subst, generics, e);
            out.push(']');
        }
        TyKind::Tuple(es) => {
            out.push('(');
            for (i, e) in es.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_ty(out, tables, subst, generics, e);
            }
            out.push(')');
        }
        TyKind::Fn(ps, r) => {
            out.push_str("fn(");
            for (i, p) in ps.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_ty(out, tables, subst, generics, p);
            }
            out.push_str(") => ");
            write_ty(out, tables, subst, generics, r);
        }
        TyKind::Unit => out.push_str("()"),
        TyKind::Ctx(..) => out.push_str("a context"),
        TyKind::SelfTy => out.push_str("Self"),
        TyKind::Error => out.push_str("<unknown>"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tables_with_prims() -> Tables {
        Tables::default()
    }

    #[test]
    fn each_primitive_is_named_by_its_own_name() {
        for &p in Prim::all() {
            assert_eq!(Prim::named(p.name()), Some(p));
        }
        assert_eq!(Prim::named("Int"), None);
    }

    #[test]
    fn each_primitive_is_the_tycon_at_its_own_id() {
        let t = Tables::default();
        for p in Prim::all() {
            assert!(matches!(t.tycon(t.prim_id(*p)).def, TyDef::Prim(q) if q == *p));
            assert_eq!(t.prim(*p), Ty::con(t.prim_id(*p), []));
            assert_eq!(p.pick(Prim::all()), *p);
        }
    }

    #[test]
    fn int_literals_unify_with_any_integer_width() {
        let t = tables_with_prims();
        let mut s = Subst::<()>::default();
        let lit = s.fresh_int((), Span::NONE);
        assert!(s.unify(&t, &lit, &t.prim(Prim::U8)).is_ok());
        assert_eq!(s.resolve(&lit), t.prim(Prim::U8));
    }

    #[test]
    fn an_integer_literal_does_not_become_a_float() {
        // There is no implicit promotion of any kind, not even for literals.
        let t = tables_with_prims();
        let mut s = Subst::<()>::default();
        let lit = s.fresh_int((), Span::NONE);
        assert!(s.unify(&t, &lit, &t.prim(Prim::F64)).is_err());
    }

    #[test]
    fn an_unpinned_literal_is_named_as_a_literal() {
        let t = tables_with_prims();
        let mut s = Subst::<()>::default();
        let int = s.fresh_int((), Span::NONE);
        let float = s.fresh_float(Span::NONE);
        assert_eq!(
            show_in_diagnostic(&t, &s, &[], &int).quoted(),
            "an integer literal"
        );
        assert_eq!(
            show_in_diagnostic(&t, &s, &[], &float).quoted(),
            "a float literal"
        );
        assert_eq!(show(&t, Some(&s), &[], &Ty::array(int)), "[<integer>]");
        assert_eq!(show(&t, Some(&s), &[], &Ty::array(float)), "[<float>]");
    }

    #[test]
    fn unconstrained_literals_default() {
        let t = tables_with_prims();
        let mut s = Subst::<()>::default();
        let i = s.fresh_int((), Span::NONE);
        let f = s.fresh_float(Span::NONE);
        s.default_numerics(&t);
        assert_eq!(s.resolve(&i), t.prim(Prim::I64));
        assert_eq!(s.resolve(&f), t.prim(Prim::F64));
    }

    #[test]
    fn a_variable_nothing_constrains_becomes_unit() {
        // Including inside a type that *is* determined: `Option<_>` is not an
        // opaque type, it is `Option<()>`, which is what lets
        // `monomorphize::descriptor` describe it and `middle::derives` generate
        // a `Show` for a failure report to call.
        let t = tables_with_prims();
        let mut s = Subst::<()>::default();
        let free = s.fresh(Span::NONE);
        let bound = s.fresh(Span::NONE);
        assert!(s.unify(&t, &bound, &t.prim(Prim::Str)).is_ok());
        let inside = Ty::tuple([free, bound]);
        s.default_unconstrained();
        assert_eq!(s.resolve(&free), Ty::UNIT);
        assert_eq!(s.resolve(&bound), t.prim(Prim::Str));
        assert_eq!(s.resolve(&inside), Ty::tuple([Ty::UNIT, t.prim(Prim::Str)]));
    }

    #[test]
    fn occurs_check() {
        let t = tables_with_prims();
        let mut s = Subst::<()>::default();
        let v = s.fresh(Span::NONE);
        let arr = Ty::array(v);
        assert!(s.unify(&t, &v, &arr).is_err());
    }

    #[test]
    fn the_error_type_unifies_with_anything() {
        let t = tables_with_prims();
        let mut s = Subst::<()>::default();
        assert!(s.unify(&t, &Ty::ERROR, &t.prim(Prim::Str)).is_ok());
        assert!(s.unify(&t, &t.prim(Prim::Bool), &Ty::ERROR).is_ok());
    }

    #[test]
    fn int_ranges_are_exact() {
        assert_eq!(Prim::U8.int_range(), Some((0, 255)));
        assert_eq!(Prim::I8.int_range(), Some((-128, 127)));
        assert_eq!(Prim::U64.int_range(), Some((0, u64::MAX as u128)));
    }

    #[test]
    fn the_wide_integers_are_bigints_and_nothing_else_is() {
        // The line is the width a double still holds every integer of.
        let wide = [Prim::I64, Prim::U64, Prim::I128, Prim::U128];
        assert!(wide.iter().all(|p| p.is_bigint()));
        let narrow = [
            Prim::I8,
            Prim::I16,
            Prim::I32,
            Prim::U8,
            Prim::U16,
            Prim::U32,
        ];
        assert!(narrow.iter().all(|p| !p.is_bigint()));
        assert!([Prim::F32, Prim::F64, Prim::Bool, Prim::Str]
            .iter()
            .all(|p| !p.is_bigint()));
    }
}
