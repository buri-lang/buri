//! Typed, immutable Verification IR consumed by all verification passes.

use std::collections::BTreeMap;

use buri_diagnostics::diagnostics::Span;
use buri_semantics::compiler::semantics::types::{
    ConstId, CtxTypeId, FieldId, FnId, MethodId, ModuleId, Prim, TraitId, TyConId, VariantId,
};
use buri_syntax::parsing::tree::RecurseDir;

/// Local variable identifier within a single verification item.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct VariableId(pub u32);

/// Whole lowered verification program.
#[derive(Clone, Debug, Default)]
pub struct VerificationProgram {
    pub functions: BTreeMap<FnId, VerificationFunction>,
    pub constants: BTreeMap<ConstId, VerificationConstant>,
    pub structs: BTreeMap<TyConId, VerificationStruct>,
    pub enums: BTreeMap<TyConId, VerificationEnum>,
    pub enum_payload_types: BTreeMap<TyConId, Vec<VerificationType>>,
    pub refinements: Vec<VerificationRefinement>,
}

/// Lowered enum variant metadata for Lean 4 export and exhaustiveness.
#[derive(Clone, Debug)]
pub struct VerificationEnumVariant {
    pub name: String,
    pub field_types: Vec<VerificationType>,
}

/// Lowered enum type metadata.
#[derive(Clone, Debug)]
pub struct VerificationEnum {
    pub id: TyConId,
    pub module: ModuleId,
    pub name: String,
    pub span: Span,
    pub type_params: usize,
    pub variants: Vec<VerificationEnumVariant>,
}

/// Local variable declaration inside a function, constant, struct, or refinement.
#[derive(Clone, Debug)]
pub struct VerificationLocal {
    pub id: VariableId,
    pub name: String,
    pub type_: VerificationType,
    pub span: Span,
}

/// Checked contract clause (`requires`, `ensures`, `invariant`, `transition`, `onCrash`, `terminates`).
#[derive(Clone, Debug)]
pub struct VerificationClause {
    pub name: Option<String>,
    pub expression: VerificationExpression,
    pub span: Span,
}

/// Checked `recurses` clause with direction and measure expression.
#[derive(Clone, Debug)]
pub struct VerificationRecurseClause {
    pub name: Option<String>,
    pub expression: VerificationExpression,
    pub direction: RecurseDir,
    pub span: Span,
}

/// Lowered function item for verification.
#[derive(Clone, Debug)]
pub struct VerificationFunction {
    pub id: FnId,
    pub module: ModuleId,
    pub name: String,
    pub type_params: usize,
    pub span: Span,
    pub parameters: Vec<VariableId>,
    pub return_variable: Option<VariableId>,
    pub locals: Vec<VerificationLocal>,
    pub return_type: VerificationType,
    pub body: Option<VerificationExpression>,
    pub requires: Vec<VerificationClause>,
    pub ensures: Vec<VerificationClause>,
    pub on_crash: Vec<VerificationClause>,
    pub recurses: Option<VerificationRecurseClause>,
    pub terminates: Option<VerificationClause>,
    pub is_trait_implementation: bool,
    pub is_stdlib: bool,
    /// True iff the function has a body and carries no effect bounds or effect parameters.
    /// Pure functions can be treated as deterministic mathematical functions in congruence closure.
    pub is_pure: bool,
    pub needs_verification: bool,
}

/// Lowered module-level constant item for verification.
#[derive(Clone, Debug)]
pub struct VerificationConstant {
    pub id: ConstId,
    pub module: ModuleId,
    pub name: String,
    pub span: Span,
    pub locals: Vec<VerificationLocal>,
    pub type_: VerificationType,
    pub body: VerificationExpression,
    pub needs_verification: bool,
}

/// Lowered record-struct verification metadata (invariants, transitions, equality).
#[derive(Clone, Debug)]
pub struct VerificationStruct {
    pub id: TyConId,
    pub module: ModuleId,
    pub name: String,
    pub span: Span,
    pub type_params: usize,
    pub self_variable: Option<VariableId>,
    pub locals: Vec<VerificationLocal>,
    pub field_types: Vec<VerificationType>,
    pub invariants: Vec<VerificationClause>,
    pub transitions: Vec<VerificationClause>,
    pub has_structural_equality: bool,
    pub is_flags: bool,
}

/// Lowered `refinement` proof declaration.
#[derive(Clone, Debug)]
pub struct VerificationRefinement {
    pub name: String,
    pub module: ModuleId,
    pub span: Span,
    pub project: Option<VerificationRefinementProject>,
    pub obligations: Vec<VerificationRefinementObligation>,
}

/// Abstraction projection function inside a `refinement` declaration.
#[derive(Clone, Debug)]
pub struct VerificationRefinementProject {
    pub locals: Vec<VerificationLocal>,
    pub parameters: Vec<VariableId>,
    pub state_parameter_index: usize,
    pub concrete_type: VerificationType,
    pub abstract_type: VerificationType,
    pub body: VerificationExpression,
    pub span: Span,
}

/// One proof obligation inside a `refinement` declaration.
#[derive(Clone, Debug)]
pub struct VerificationRefinementObligation {
    pub name: String,
    pub span: Span,
    pub locals: Vec<VerificationLocal>,
    pub parameters: Vec<VariableId>,
    pub requires: Vec<VerificationClause>,
    pub kind: VerificationRefinementObligationKind,
}

/// All five refinement obligation shapes.
#[derive(Clone, Debug)]
pub enum VerificationRefinementObligationKind {
    InitMapsTo {
        concrete: VerificationExpression,
        abstract_: VerificationExpression,
    },
    InitEnsures {
        predicate: VerificationExpression,
    },
    StepMapsTo {
        concrete: VerificationExpression,
        abstract_: VerificationExpression,
    },
    StepEnsures {
        predicate: VerificationExpression,
    },
    Internal {
        state_parameter_index: usize,
        concrete: VerificationExpression,
        decreases: Option<VerificationClause>,
    },
}

/// Explicit type representation for verification expressions and locals.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum VerificationType {
    Primitive(Prim),
    Parameter(u32),
    Tuple(Vec<VerificationType>),
    Array(Box<VerificationType>),
    Constructed {
        constructor: TyConId,
        type_arguments: Vec<VerificationType>,
    },
    Function {
        parameters: Vec<VerificationType>,
        return_type: Box<VerificationType>,
    },
    Context {
        context_type: CtxTypeId,
        type_arguments: Vec<VerificationType>,
    },
    Unit,
    SelfType,
    Unknown,
}

/// Typed verification expression node.
#[derive(Clone, Debug)]
pub struct VerificationExpression {
    pub kind: VerificationExpressionKind,
    pub type_: VerificationType,
    pub span: Span,
}

impl VerificationExpression {
    pub fn new(
        kind: VerificationExpressionKind,
        type_: VerificationType,
        span: Span,
    ) -> VerificationExpression {
        VerificationExpression { kind, type_, span }
    }
}

/// Literal values with exact integer magnitude and width.
#[derive(Clone, Debug)]
pub enum VerificationLiteral {
    Integer {
        magnitude: u128,
        negative: bool,
        width: Prim,
    },
    Float(f64),
    Character(char),
    Boolean(bool),
    String(String),
    Unit,
}

/// Unary primitive operations.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum VerificationUnaryOperator {
    Negate,
    BitwiseNot,
    LogicalNot,
}

/// Binary primitive operations.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum VerificationPrimitiveOperator {
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
    BitwiseAnd,
    BitwiseOr,
    BitwiseXor,
    StructuralEqual,
    StructuralNotEqual,
    FloatEqual,
    FloatNotEqual,
    LessThan,
    LessThanOrEqual,
    GreaterThan,
    GreaterThanOrEqual,
}

/// Early-exit target for `?`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum VerificationTryKind {
    Option,
    Result,
}

/// Recognized standard-library list operations.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ListOperation {
    Length,
    IsEmpty,
    Get,
    At,
    Push,
    PushFront,
    Concat,
    Reverse,
    Take,
    Drop,
    Slice,
    Fold,
    FoldCtx,
    Filter,
    FilterCtx,
    Map,
    MapCtx,
}

/// Recognized standard-library string operations.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum StringOperation {
    Length,
    IsEmpty,
}

/// Recognized standard-library set operations.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SetOperation {
    Empty,
    Has,
    Insert,
    Remove,
    Union,
    Intersect,
    Difference,
    Length,
    IsEmpty,
}

/// Recognized standard-library map operations.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum MapOperation {
    Empty,
    Get,
    Has,
    Insert { structural_key_eq: bool },
    Remove { structural_key_eq: bool },
    Length,
    IsEmpty,
}

/// Recognized standard-library option operations.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum OptionOperation {
    WithDefault,
    IsSome,
    IsNone,
}

/// Recognized standard-library result operations.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ResultOperation {
    IsOk,
    IsErr,
}

/// Recognized standard-library path operations.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PathOperation {
    Parent,
}

/// Recognized filesystem durability operations for `onCrash`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum FileSystemOperation {
    WriteArgument(usize),
    WriteAtomicArgument(usize),
    DirMutateArgument(usize),
    RenameArguments(usize, usize),
    SyncArgument(usize),
    WriteUnknown,
}

/// Recognized standard-library operations classified once during lowering.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum KnownOperation {
    List(ListOperation),
    String(StringOperation),
    Set(SetOperation),
    Map(MapOperation),
    Option(OptionOperation),
    Result(ResultOperation),
    Path(PathOperation),
    FileSystem(FileSystemOperation),
}

/// Target of a verification call expression.
#[derive(Clone, Debug)]
pub enum VerificationCallee {
    Direct {
        function: FnId,
        type_arguments: Vec<VerificationType>,
    },
    Known {
        operation: KnownOperation,
        function: Option<FnId>,
        type_arguments: Vec<VerificationType>,
    },
    Trait {
        trait_id: TraitId,
        method: MethodId,
        receiver_type: VerificationType,
        type_arguments: Vec<VerificationType>,
        structural_equality: bool,
        /// True iff `Equal` on `receiver_type` is reflexive under Buri SPEC 7.2
        /// (allows `Float` and float-bearing derived/stdlib types, still rejects custom `impl Equal`).
        /// Safe ONLY for proving `a == b` from term identity `Fact::Eq(a, b)`, NEVER for assuming `Fact::Eq`.
        reflexive_equality: bool,
    },
    RefinementProject,
    Opaque {
        reason: &'static str,
    },
}

/// One arm of a `Match` expression.
#[derive(Clone, Debug)]
pub struct VerificationMatchArm {
    pub pattern: VerificationPattern,
    pub guard: Option<VerificationExpression>,
    pub body: VerificationExpression,
    pub span: Span,
}

/// Typed pattern inside `Let` or `Match`.
#[derive(Clone, Debug)]
pub struct VerificationPattern {
    pub kind: VerificationPatternKind,
    pub type_: VerificationType,
    pub span: Span,
}

/// One field inside a struct or variant pattern.
#[derive(Clone, Debug)]
pub struct VerificationFieldPattern {
    pub field_index: FieldId,
    pub pattern: VerificationPattern,
}

/// Tail of an array pattern.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum VerificationArrayRest {
    None,
    Ignored,
    Bound(VariableId),
}

/// Pattern forms preserved for `Match` and `Let`.
#[derive(Clone, Debug)]
pub enum VerificationPatternKind {
    Wildcard,
    Bind {
        variable: VariableId,
        subpattern: Option<Box<VerificationPattern>>,
    },
    Literal(VerificationLiteral),
    Tuple(Vec<VerificationPattern>),
    Struct {
        constructor: TyConId,
        fields: Vec<VerificationFieldPattern>,
    },
    Variant {
        constructor: TyConId,
        variant_tag: VariantId,
        fields: Vec<VerificationFieldPattern>,
    },
    Array {
        element_type: VerificationType,
        elements: Vec<VerificationPattern>,
        rest: VerificationArrayRest,
    },
    Or(Vec<VerificationPattern>),
    Unsupported {
        reason: &'static str,
    },
}

/// All expression kinds in the Verification IR.
#[derive(Clone, Debug)]
pub enum VerificationExpressionKind {
    Literal(VerificationLiteral),
    Variable(VariableId),
    Constant(ConstId),
    Let {
        pattern: VerificationPattern,
        value: Box<VerificationExpression>,
        body: Box<VerificationExpression>,
    },
    If {
        condition: Box<VerificationExpression>,
        then_branch: Box<VerificationExpression>,
        else_branch: Box<VerificationExpression>,
    },
    Match {
        scrutinee: Box<VerificationExpression>,
        arms: Vec<VerificationMatchArm>,
    },
    And {
        left: Box<VerificationExpression>,
        right: Box<VerificationExpression>,
    },
    Or {
        left: Box<VerificationExpression>,
        right: Box<VerificationExpression>,
    },
    Try {
        base: Box<VerificationExpression>,
        kind: VerificationTryKind,
    },
    Unary {
        operator: VerificationUnaryOperator,
        operand: Box<VerificationExpression>,
    },
    Primitive {
        operator: VerificationPrimitiveOperator,
        primitive: Prim,
        arguments: Vec<VerificationExpression>,
    },
    Struct {
        constructor: TyConId,
        type_arguments: Vec<VerificationType>,
        fields: Vec<VerificationExpression>,
    },
    Field {
        base: Box<VerificationExpression>,
        field_index: FieldId,
    },
    Enum {
        constructor: TyConId,
        type_arguments: Vec<VerificationType>,
        variant_tag: VariantId,
        fields: Vec<VerificationExpression>,
    },
    Tuple(Vec<VerificationExpression>),
    TupleIndex {
        base: Box<VerificationExpression>,
        element_index: usize,
    },
    Array {
        element_type: VerificationType,
        elements: Vec<VerificationExpression>,
    },
    Index {
        base: Box<VerificationExpression>,
        index: Box<VerificationExpression>,
        element_type: VerificationType,
    },
    Call {
        callee: VerificationCallee,
        arguments: Vec<VerificationExpression>,
    },
    FunctionReference {
        function: FnId,
        type_arguments: Vec<VerificationType>,
    },
    Lambda {
        parameters: Vec<VariableId>,
        captures: Vec<VariableId>,
        body: Box<VerificationExpression>,
    },
    Forall {
        variable: VariableId,
        variable_type: VerificationType,
        condition: Option<Box<VerificationExpression>>,
        body: Box<VerificationExpression>,
    },
    Old(Box<VerificationExpression>),
    Unsupported {
        reason: &'static str,
    },
}
