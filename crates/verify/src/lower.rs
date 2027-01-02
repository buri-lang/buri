//! Single fail-closed lowering pass from checked typed syntax to [`VerificationProgram`].

use std::collections::{HashMap, HashSet};

use buri_diagnostics::diagnostics::Span;
use buri_semantics::compiler::semantics::resolve::Checked;
use buri_semantics::compiler::semantics::typed;
use buri_semantics::compiler::semantics::types::{
    FieldId, FnId, LocalId, MethodId, Prim, TraitId, Ty, TyConId, TyDef, TyKind,
};

use crate::ir::{
    FileSystemOperation, KnownOperation, ListOperation, MapOperation, OptionOperation,
    PathOperation, ResultOperation, SetOperation, StringOperation, VariableId,
    VerificationArrayRest, VerificationCallee, VerificationClause, VerificationConstant,
    VerificationEnum, VerificationEnumVariant, VerificationExpression, VerificationExpressionKind,
    VerificationFieldPattern, VerificationFunction, VerificationLiteral, VerificationLocal,
    VerificationMatchArm, VerificationPattern, VerificationPatternKind,
    VerificationPrimitiveOperator, VerificationProgram, VerificationRecurseClause,
    VerificationRefinement, VerificationRefinementObligation, VerificationRefinementObligationKind,
    VerificationRefinementProject, VerificationStruct, VerificationTryKind, VerificationType,
    VerificationUnaryOperator,
};

/// Lower a checked Buri program into the typed Verification IR.
pub fn lower_program(checked: &Checked) -> VerificationProgram {
    let mut program = VerificationProgram::default();

    let mut function_ids: Vec<FnId> = checked
        .bodies
        .keys()
        .chain(checked.fn_contracts.keys())
        .collect();
    function_ids.sort_by_key(|id| id.index());
    function_ids.dedup();
    for function_id in function_ids {
        let lowered = lower_function(checked, function_id);
        program.functions.insert(function_id, lowered);
    }

    let mut constant_ids: Vec<_> = checked.consts.keys().collect();
    constant_ids.sort_by_key(|id| id.index());
    for constant_id in constant_ids {
        match checked.consts.get(&constant_id) {
            Some(expr) => {
                let lowered = lower_constant(checked, constant_id, expr);
                program.constants.insert(constant_id, lowered);
            }
            None => {}
        }
    }

    for (con_id, tycon) in checked.tables.tycons.entries() {
        match &tycon.def {
            TyDef::Struct { .. } => {
                let lowered = lower_struct(checked, con_id);
                program.structs.insert(con_id, lowered);
            }
            TyDef::Enum { variants } => {
                let mut payloads = Vec::new();
                let mut lowered_variants = Vec::with_capacity(variants.len());
                for variant in variants {
                    let mut vfields = Vec::with_capacity(variant.fields.len());
                    for field in &variant.fields {
                        let fty = lower_type(checked, field.ty);
                        payloads.push(fty.clone());
                        vfields.push(fty);
                    }
                    lowered_variants.push(VerificationEnumVariant {
                        name: variant.name.clone(),
                        field_types: vfields,
                    });
                }
                program.enum_payload_types.insert(con_id, payloads);
                program.enums.insert(
                    con_id,
                    VerificationEnum {
                        id: con_id,
                        module: tycon.module,
                        name: tycon.name.clone(),
                        span: tycon.span,
                        type_params: tycon.generics.len(),
                        variants: lowered_variants,
                    },
                );
            }
            TyDef::Prim(_) => {}
        }
    }

    for refinement in &checked.refinements {
        program
            .refinements
            .push(lower_refinement(checked, refinement));
    }

    program
}

/// Lower one semantic type to [`VerificationType`].
pub fn lower_type(checked: &Checked, ty: Ty) -> VerificationType {
    match ty.kind() {
        TyKind::Con(con_id, args) => match &checked.tables.tycon(*con_id).def {
            TyDef::Prim(prim) => VerificationType::Primitive(*prim),
            TyDef::Struct { .. } | TyDef::Enum { .. } => VerificationType::Constructed {
                constructor: *con_id,
                type_arguments: args.iter().map(|a| lower_type(checked, *a)).collect(),
            },
        },
        TyKind::Param(index) => VerificationType::Parameter(*index),
        TyKind::Tuple(elements) => {
            VerificationType::Tuple(elements.iter().map(|e| lower_type(checked, *e)).collect())
        }
        TyKind::Array(element) => VerificationType::Array(Box::new(lower_type(checked, *element))),
        TyKind::Fn(params, ret) => VerificationType::Function {
            parameters: params.iter().map(|p| lower_type(checked, *p)).collect(),
            return_type: Box::new(lower_type(checked, *ret)),
        },
        TyKind::Ctx(ctx_type, args) => VerificationType::Context {
            context_type: *ctx_type,
            type_arguments: args.iter().map(|a| lower_type(checked, *a)).collect(),
        },
        TyKind::Unit => VerificationType::Unit,
        TyKind::SelfTy => VerificationType::SelfType,
        TyKind::Var(_) | TyKind::Error => VerificationType::Unknown,
    }
}

/// True only when `==` on `ty` is guaranteed to be structural (extensional) equality.
///
/// Returns `false` for floats (under SPEC 7.2 `-0.0 == +0.0` conflates distinct bit patterns),
/// unresolved generic parameters, custom `impl Equal`, and any composite type containing them.
pub fn type_has_structural_equality(checked: &Checked, ty: Ty) -> bool {
    let mut visiting = HashSet::new();
    type_has_equality_inner(checked, ty, false, &mut visiting)
}

/// True iff `ty`'s `Equal` implementation is reflexive under Buri SPEC 7.2
/// (`NaN == NaN` is true, `-0.0 == 0.0` is true; allows `Float` and float-bearing
/// derived/stdlib containers while still rejecting custom `impl Equal`).
/// Safe ONLY for proving `a == b` from term identity `Fact::Eq(a, b)`.
pub fn type_has_reflexive_equality(checked: &Checked, ty: Ty) -> bool {
    let mut visiting = HashSet::new();
    type_has_equality_inner(checked, ty, true, &mut visiting)
}

fn type_has_equality_inner(
    checked: &Checked,
    ty: Ty,
    allow_float: bool,
    visiting: &mut HashSet<TyConId>,
) -> bool {
    match ty.kind() {
        TyKind::Unit => true,
        TyKind::Array(element) => type_has_equality_inner(checked, *element, allow_float, visiting),
        TyKind::Tuple(elements) => elements
            .iter()
            .all(|e| type_has_equality_inner(checked, *e, allow_float, visiting)),
        TyKind::Con(con_id, args) => {
            let tycon = checked.tables.tycon(*con_id);
            let is_stdlib_collection = match tycon.name.as_str() {
                "Map" => checked.map_module == Some(tycon.module),
                "OrderedMap" => checked.ordered_map_module == Some(tycon.module),
                "Set" => checked.set_module == Some(tycon.module),
                "IndexSet" => checked.index_set.is_some_and(|is| is.con == *con_id),
                _ => false,
            };
            match is_stdlib_collection {
                true => {
                    return args
                        .iter()
                        .all(|a| type_has_equality_inner(checked, *a, allow_float, visiting));
                }
                false => {}
            }
            match &tycon.def {
                TyDef::Prim(prim) => match matches!(prim, Prim::F32 | Prim::F64) {
                    true => allow_float,
                    false => true,
                },
                TyDef::Struct { fields, .. } => {
                    match (
                        con_has_derived_equal(checked, *con_id),
                        visiting.insert(*con_id),
                    ) {
                        (false, _) => return false,
                        (true, false) => return true,
                        (true, true) => {}
                    }
                    let args_ok = args
                        .iter()
                        .all(|a| type_has_equality_inner(checked, *a, allow_float, visiting));
                    let ok = match args_ok {
                        false => false,
                        true => fields.iter().all(|f| {
                            let concrete = buri_semantics::compiler::semantics::types::substitute(
                                &f.ty, args, None,
                            );
                            type_has_equality_inner(checked, concrete, allow_float, visiting)
                        }),
                    };
                    visiting.remove(con_id);
                    ok
                }
                TyDef::Enum { variants } => {
                    let is_std_enum = match (
                        checked.option_module == Some(tycon.module),
                        checked.result_module == Some(tycon.module),
                    ) {
                        (true, _) | (_, true) => true,
                        (false, false) => false,
                    };
                    let has_eq = match is_std_enum {
                        true => true,
                        false => con_has_derived_equal(checked, *con_id),
                    };
                    match (has_eq, visiting.insert(*con_id)) {
                        (false, _) => return false,
                        (true, false) => return true,
                        (true, true) => {}
                    }
                    let args_ok = args
                        .iter()
                        .all(|a| type_has_equality_inner(checked, *a, allow_float, visiting));
                    let ok = match args_ok {
                        false => false,
                        true => variants.iter().all(|v| {
                            v.fields.iter().all(|f| {
                                let concrete =
                                    buri_semantics::compiler::semantics::types::substitute(
                                        &f.ty, args, None,
                                    );
                                type_has_equality_inner(checked, concrete, allow_float, visiting)
                            })
                        }),
                    };
                    visiting.remove(con_id);
                    ok
                }
            }
        }
        TyKind::Param(_)
        | TyKind::Var(_)
        | TyKind::Fn(..)
        | TyKind::Ctx(..)
        | TyKind::SelfTy
        | TyKind::Error => false,
    }
}

fn is_builtin_equal_trait(_checked: &Checked, trait_id: TraitId) -> bool {
    trait_id == TraitId::EQUAL
}

fn con_has_derived_trait(checked: &Checked, trait_id: TraitId, con_id: TyConId) -> bool {
    checked
        .tables
        .impls
        .get(&(trait_id, con_id))
        .is_some_and(|imp| imp.is_derived())
}

fn con_has_derived_equal(checked: &Checked, con_id: TyConId) -> bool {
    con_has_derived_trait(checked, TraitId::EQUAL, con_id)
}

/// True iff `ty`'s key-equivalence semantics for `key_trait` (`TraitId::ORDERED`
/// for `OrderedMap`, `TraitId::HASH` for `Map`) agree with structural equality.
/// Rejects `Float` and any user type with a custom (non-derived) `Equal`,
/// `Ordered`, or `Hash` implementation so collection frame axioms stay sound.
fn type_has_canonical_key_semantics(checked: &Checked, ty: Ty, key_trait: TraitId) -> bool {
    let mut visiting = HashSet::new();
    type_has_canonical_key_semantics_inner(checked, ty, key_trait, &mut visiting)
}

fn type_has_canonical_key_semantics_inner(
    checked: &Checked,
    ty: Ty,
    key_trait: TraitId,
    visiting: &mut HashSet<TyConId>,
) -> bool {
    match ty.kind() {
        TyKind::Unit => true,
        TyKind::Tuple(elements) => elements
            .iter()
            .all(|e| type_has_canonical_key_semantics_inner(checked, *e, key_trait, visiting)),
        TyKind::Array(elem) => {
            type_has_canonical_key_semantics_inner(checked, *elem, key_trait, visiting)
        }
        TyKind::Con(con_id, args) => {
            let tycon = checked.tables.tycon(*con_id);
            match &tycon.def {
                TyDef::Prim(prim) => !matches!(prim, Prim::F32 | Prim::F64),
                TyDef::Struct { fields, .. } => {
                    let is_canonical = match (
                        con_has_derived_equal(checked, *con_id),
                        con_has_derived_trait(checked, key_trait, *con_id),
                    ) {
                        (true, true) => true,
                        _ => false,
                    };
                    match (is_canonical, visiting.insert(*con_id)) {
                        (false, _) => return false,
                        (true, false) => return true,
                        (true, true) => {}
                    }
                    let args_ok = args.iter().all(|a| {
                        type_has_canonical_key_semantics_inner(checked, *a, key_trait, visiting)
                    });
                    let ok = match args_ok {
                        false => false,
                        true => fields.iter().all(|f| {
                            let concrete = buri_semantics::compiler::semantics::types::substitute(
                                &f.ty, args, None,
                            );
                            type_has_canonical_key_semantics_inner(
                                checked, concrete, key_trait, visiting,
                            )
                        }),
                    };
                    visiting.remove(con_id);
                    ok
                }
                TyDef::Enum { variants } => {
                    let is_std_enum = match (
                        checked.option_module == Some(tycon.module),
                        checked.result_module == Some(tycon.module),
                    ) {
                        (true, _) | (_, true) => true,
                        (false, false) => false,
                    };
                    let is_canonical = match is_std_enum {
                        true => true,
                        false => match (
                            con_has_derived_equal(checked, *con_id),
                            con_has_derived_trait(checked, key_trait, *con_id),
                        ) {
                            (true, true) => true,
                            _ => false,
                        },
                    };
                    match (is_canonical, visiting.insert(*con_id)) {
                        (false, _) => return false,
                        (true, false) => return true,
                        (true, true) => {}
                    }
                    let args_ok = args.iter().all(|a| {
                        type_has_canonical_key_semantics_inner(checked, *a, key_trait, visiting)
                    });
                    let ok = match args_ok {
                        false => false,
                        true => variants.iter().all(|v| {
                            v.fields.iter().all(|f| {
                                let concrete =
                                    buri_semantics::compiler::semantics::types::substitute(
                                        &f.ty, args, None,
                                    );
                                type_has_canonical_key_semantics_inner(
                                    checked, concrete, key_trait, visiting,
                                )
                            })
                        }),
                    };
                    visiting.remove(con_id);
                    ok
                }
            }
        }
        TyKind::Param(_)
        | TyKind::Var(_)
        | TyKind::Fn(..)
        | TyKind::Ctx(..)
        | TyKind::SelfTy
        | TyKind::Error => false,
    }
}

fn integer_width_of_type(checked: &Checked, ty: Ty) -> Prim {
    match ty.kind() {
        TyKind::Con(con_id, _) => match &checked.tables.tycon(*con_id).def {
            TyDef::Prim(prim) => *prim,
            TyDef::Struct { .. } | TyDef::Enum { .. } => Prim::I64,
        },
        TyKind::Var(_)
        | TyKind::Param(_)
        | TyKind::Array(_)
        | TyKind::Tuple(_)
        | TyKind::Fn(..)
        | TyKind::Unit
        | TyKind::Ctx(..)
        | TyKind::SelfTy
        | TyKind::Error => Prim::I64,
    }
}

fn con_is_flags(checked: &Checked, con_id: TyConId) -> bool {
    checked.tables.flags_word(con_id).is_some()
}

struct Lowerer<'a> {
    checked: &'a Checked,
    locals: Vec<VerificationLocal>,
    local_map: HashMap<LocalId, VariableId>,
    next_variable: u32,
    project_local: Option<LocalId>,
}

impl<'a> Lowerer<'a> {
    fn new(checked: &'a Checked) -> Lowerer<'a> {
        Lowerer {
            checked,
            locals: Vec::new(),
            local_map: HashMap::new(),
            next_variable: 0,
            project_local: None,
        }
    }

    fn seed_locals(&mut self, source: &typed::Locals) {
        for (local_id, info) in source.entries() {
            let variable = self.alloc_variable(
                info.name.as_str().to_string(),
                lower_type(self.checked, info.ty),
                info.span,
            );
            self.local_map.insert(local_id, variable);
        }
    }

    fn alloc_variable(&mut self, name: String, type_: VerificationType, span: Span) -> VariableId {
        let id = VariableId(self.next_variable);
        self.next_variable = self.next_variable.saturating_add(1);
        self.locals.push(VerificationLocal {
            id,
            name,
            type_,
            span,
        });
        id
    }

    fn lookup_local(&mut self, local_id: LocalId, fallback_ty: Ty, span: Span) -> VariableId {
        match self.local_map.get(&local_id) {
            Some(&variable) => return variable,
            None => {}
        }
        let variable = self.alloc_variable(
            format!("local_{}", local_id.index()),
            lower_type(self.checked, fallback_ty),
            span,
        );
        self.local_map.insert(local_id, variable);
        variable
    }

    fn lower_clause(&mut self, clause: &typed::ContractClause) -> VerificationClause {
        VerificationClause {
            name: clause.name.clone(),
            expression: self.lower_expression(&clause.expr),
            span: clause.span,
        }
    }

    fn lower_expression(&mut self, expr: &typed::Expr) -> VerificationExpression {
        let type_ = lower_type(self.checked, expr.ty);
        let span = expr.span;
        let kind = match &expr.kind {
            typed::ExprKind::Int(magnitude, negative) => {
                let width = integer_width_of_type(self.checked, expr.ty);
                VerificationExpressionKind::Literal(VerificationLiteral::Integer {
                    magnitude: magnitude.get(),
                    negative: *negative,
                    width,
                })
            }
            typed::ExprKind::Float(value) => {
                VerificationExpressionKind::Literal(VerificationLiteral::Float(*value))
            }
            typed::ExprKind::Char(value) => {
                VerificationExpressionKind::Literal(VerificationLiteral::Character(*value))
            }
            typed::ExprKind::Bool(value) => {
                VerificationExpressionKind::Literal(VerificationLiteral::Boolean(*value))
            }
            typed::ExprKind::Str(text) => VerificationExpressionKind::Literal(
                VerificationLiteral::String(text.as_str().to_string()),
            ),
            typed::ExprKind::Unit => VerificationExpressionKind::Literal(VerificationLiteral::Unit),
            typed::ExprKind::Local(local_id) => {
                let variable = self.lookup_local(*local_id, expr.ty, span);
                VerificationExpressionKind::Variable(variable)
            }
            typed::ExprKind::Const(const_id) => VerificationExpressionKind::Constant(*const_id),
            typed::ExprKind::FnRef(callee) => VerificationExpressionKind::FunctionReference {
                function: callee.id,
                type_arguments: callee
                    .targs
                    .iter()
                    .map(|t| lower_type(self.checked, *t))
                    .collect(),
            },
            typed::ExprKind::Lambda {
                params,
                body,
                captures,
            } => {
                let parameters = params
                    .iter()
                    .map(|p| self.lookup_local(*p, Ty::ERROR, span))
                    .collect();
                let captures = captures
                    .iter()
                    .map(|c| self.lookup_local(*c, Ty::ERROR, span))
                    .collect();
                let body = Box::new(self.lower_expression(body));
                VerificationExpressionKind::Lambda {
                    parameters,
                    captures,
                    body,
                }
            }
            typed::ExprKind::CallFn { func, args } => {
                let arguments: Vec<VerificationExpression> =
                    args.iter().map(|a| self.lower_expression(a)).collect();
                let type_arguments: Vec<VerificationType> = func
                    .targs
                    .iter()
                    .map(|t| lower_type(self.checked, *t))
                    .collect();
                let callee = if let Some(operation) = classify_known_function(self.checked, func.id)
                {
                    let key_trait = match self.checked.ordered_map_module
                        == Some(self.checked.tables.fn_info(func.id).module)
                    {
                        true => TraitId::ORDERED,
                        false => TraitId::HASH,
                    };
                    let operation = match operation {
                        KnownOperation::Map(MapOperation::Insert { .. }) => {
                            let structural_key_eq = args
                                .len()
                                .checked_sub(2)
                                .and_then(|idx| args.get(idx))
                                .is_some_and(|key_arg| {
                                    type_has_canonical_key_semantics(
                                        self.checked,
                                        key_arg.ty,
                                        key_trait,
                                    )
                                });
                            KnownOperation::Map(MapOperation::Insert { structural_key_eq })
                        }
                        KnownOperation::Map(MapOperation::Remove { .. }) => {
                            let structural_key_eq = args.last().is_some_and(|key_arg| {
                                type_has_canonical_key_semantics(
                                    self.checked,
                                    key_arg.ty,
                                    key_trait,
                                )
                            });
                            KnownOperation::Map(MapOperation::Remove { structural_key_eq })
                        }
                        other @ KnownOperation::List(_)
                        | other @ KnownOperation::String(_)
                        | other @ KnownOperation::Set(_)
                        | other @ KnownOperation::Map(
                            MapOperation::Empty
                            | MapOperation::Get
                            | MapOperation::Has
                            | MapOperation::Length
                            | MapOperation::IsEmpty,
                        )
                        | other @ KnownOperation::Option(_)
                        | other @ KnownOperation::Result(_)
                        | other @ KnownOperation::Path(_)
                        | other @ KnownOperation::FileSystem(_) => other,
                    };
                    VerificationCallee::Known {
                        operation,
                        function: Some(func.id),
                        type_arguments,
                    }
                } else {
                    VerificationCallee::Direct {
                        function: func.id,
                        type_arguments,
                    }
                };
                VerificationExpressionKind::Call { callee, arguments }
            }
            typed::ExprKind::CallTrait {
                trait_id,
                method,
                recv,
                targs,
                args,
            } => {
                let arguments: Vec<VerificationExpression> =
                    args.iter().map(|a| self.lower_expression(a)).collect();
                let type_arguments: Vec<VerificationType> =
                    targs.iter().map(|t| lower_type(self.checked, *t)).collect();
                let callee = if let Some(fs_op) =
                    classify_fs_trait_method(self.checked, *trait_id, *method)
                {
                    VerificationCallee::Known {
                        operation: KnownOperation::FileSystem(fs_op),
                        function: None,
                        type_arguments,
                    }
                } else {
                    let (structural_equality, reflexive_equality) =
                        match is_builtin_equal_trait(self.checked, *trait_id) {
                            true => (
                                type_has_structural_equality(self.checked, *recv),
                                type_has_reflexive_equality(self.checked, *recv),
                            ),
                            false => (false, false),
                        };
                    VerificationCallee::Trait {
                        trait_id: *trait_id,
                        method: *method,
                        receiver_type: lower_type(self.checked, *recv),
                        type_arguments,
                        structural_equality,
                        reflexive_equality,
                    }
                };
                VerificationExpressionKind::Call { callee, arguments }
            }
            typed::ExprKind::CallValue { callee, args } => {
                let arguments: Vec<VerificationExpression> =
                    args.iter().map(|a| self.lower_expression(a)).collect();
                match self.project_local {
                    Some(proj) => {
                        let is_proj = match &callee.kind {
                            typed::ExprKind::Local(local_id) => *local_id == proj,
                            typed::ExprKind::Int(..)
                            | typed::ExprKind::Float(_)
                            | typed::ExprKind::Str(_)
                            | typed::ExprKind::Char(_)
                            | typed::ExprKind::Bool(_)
                            | typed::ExprKind::Unit
                            | typed::ExprKind::Const(_)
                            | typed::ExprKind::FnRef(_)
                            | typed::ExprKind::FuncRef(_)
                            | typed::ExprKind::CallValue { .. }
                            | typed::ExprKind::CallFn { .. }
                            | typed::ExprKind::CallFunc { .. }
                            | typed::ExprKind::CallTrait { .. }
                            | typed::ExprKind::StructLit { .. }
                            | typed::ExprKind::StructUpdate { .. }
                            | typed::ExprKind::EnumLit { .. }
                            | typed::ExprKind::Tuple(_)
                            | typed::ExprKind::Array { .. }
                            | typed::ExprKind::Field { .. }
                            | typed::ExprKind::TupleIndex { .. }
                            | typed::ExprKind::Index { .. }
                            | typed::ExprKind::Block { .. }
                            | typed::ExprKind::If { .. }
                            | typed::ExprKind::Match { .. }
                            | typed::ExprKind::Lambda { .. }
                            | typed::ExprKind::And { .. }
                            | typed::ExprKind::Or { .. }
                            | typed::ExprKind::Try { .. }
                            | typed::ExprKind::Forall(_)
                            | typed::ExprKind::Old(_)
                            | typed::ExprKind::Loop { .. }
                            | typed::ExprKind::Continue { .. }
                            | typed::ExprKind::Closure { .. }
                            | typed::ExprKind::Prim { .. }
                            | typed::ExprKind::Unary { .. }
                            | typed::ExprKind::Template { .. }
                            | typed::ExprKind::CtxLit { .. }
                            | typed::ExprKind::CtxGet { .. }
                            | typed::ExprKind::CtxCall { .. }
                            | typed::ExprKind::Intrinsic { .. }
                            | typed::ExprKind::Error => false,
                        };
                        match is_proj {
                            true => {
                                return VerificationExpression::new(
                                    VerificationExpressionKind::Call {
                                        callee: VerificationCallee::RefinementProject,
                                        arguments,
                                    },
                                    type_,
                                    span,
                                );
                            }
                            false => {}
                        }
                    }
                    None => {}
                }
                let lowered_callee = self.lower_expression(callee);
                let mut all_arguments = Vec::with_capacity(arguments.len().saturating_add(1));
                all_arguments.push(lowered_callee);
                all_arguments.extend(arguments);
                VerificationExpressionKind::Call {
                    callee: VerificationCallee::Opaque {
                        reason: "indirect function call",
                    },
                    arguments: all_arguments,
                }
            }
            typed::ExprKind::StructLit { con, targs, fields } => {
                VerificationExpressionKind::Struct {
                    constructor: *con,
                    type_arguments: targs.iter().map(|t| lower_type(self.checked, *t)).collect(),
                    fields: fields.iter().map(|f| self.lower_expression(f)).collect(),
                }
            }
            typed::ExprKind::StructUpdate { con, base, updates } => {
                return self.lower_struct_update(*con, base, updates, expr.ty, type_, span);
            }
            typed::ExprKind::EnumLit {
                con,
                targs,
                variant,
                args,
            } => VerificationExpressionKind::Enum {
                constructor: *con,
                type_arguments: targs.iter().map(|t| lower_type(self.checked, *t)).collect(),
                variant_tag: *variant,
                fields: args.iter().map(|a| self.lower_expression(a)).collect(),
            },
            typed::ExprKind::Tuple(elements) => VerificationExpressionKind::Tuple(
                elements.iter().map(|e| self.lower_expression(e)).collect(),
            ),
            typed::ExprKind::Array { elem, elems } => VerificationExpressionKind::Array {
                element_type: lower_type(self.checked, *elem),
                elements: elems.iter().map(|e| self.lower_expression(e)).collect(),
            },
            typed::ExprKind::Field { base, index } => VerificationExpressionKind::Field {
                base: Box::new(self.lower_expression(base)),
                field_index: *index,
            },
            typed::ExprKind::TupleIndex { base, index } => VerificationExpressionKind::TupleIndex {
                base: Box::new(self.lower_expression(base)),
                element_index: index.index(),
            },
            typed::ExprKind::Index { base, index, elem } => VerificationExpressionKind::Index {
                base: Box::new(self.lower_expression(base)),
                index: Box::new(self.lower_expression(index)),
                element_type: lower_type(self.checked, *elem),
            },
            typed::ExprKind::Block { stmts, tail } => {
                return self.lower_block(stmts, tail.as_deref(), type_, span);
            }
            typed::ExprKind::If { cond, then, else_ } => VerificationExpressionKind::If {
                condition: Box::new(self.lower_expression(cond)),
                then_branch: Box::new(self.lower_expression(then)),
                else_branch: Box::new(self.lower_expression(else_)),
            },
            typed::ExprKind::Match { scrutinee, arms } => VerificationExpressionKind::Match {
                scrutinee: Box::new(self.lower_expression(scrutinee)),
                arms: arms
                    .iter()
                    .map(|arm| VerificationMatchArm {
                        pattern: self.lower_pattern(&arm.pattern),
                        guard: arm.guard.as_ref().map(|g| self.lower_expression(g)),
                        body: self.lower_expression(&arm.body),
                        span: arm.span,
                    })
                    .collect(),
            },
            typed::ExprKind::And { lhs, rhs } => VerificationExpressionKind::And {
                left: Box::new(self.lower_expression(lhs)),
                right: Box::new(self.lower_expression(rhs)),
            },
            typed::ExprKind::Or { lhs, rhs } => VerificationExpressionKind::Or {
                left: Box::new(self.lower_expression(lhs)),
                right: Box::new(self.lower_expression(rhs)),
            },
            typed::ExprKind::Try { base, kind } => VerificationExpressionKind::Try {
                base: Box::new(self.lower_expression(base)),
                kind: match kind {
                    typed::OptionOrResult::Option => VerificationTryKind::Option,
                    typed::OptionOrResult::Result => VerificationTryKind::Result,
                },
            },
            typed::ExprKind::Forall(forall) => {
                let variable = self.lookup_local(forall.var, forall.var_ty, span);
                let variable_type = lower_type(self.checked, forall.var_ty);
                let condition = forall
                    .cond
                    .as_ref()
                    .map(|c| Box::new(self.lower_expression(c)));
                let body = Box::new(self.lower_expression(&forall.body));
                VerificationExpressionKind::Forall {
                    variable,
                    variable_type,
                    condition,
                    body,
                }
            }
            typed::ExprKind::Old(inner) => {
                VerificationExpressionKind::Old(Box::new(self.lower_expression(inner)))
            }
            typed::ExprKind::Prim { op, prim, args } => {
                let is_float = matches!(prim, Prim::F32 | Prim::F64);
                let operator = match op {
                    typed::PrimOp::Add => VerificationPrimitiveOperator::Add,
                    typed::PrimOp::Sub => VerificationPrimitiveOperator::Subtract,
                    typed::PrimOp::Mul => VerificationPrimitiveOperator::Multiply,
                    typed::PrimOp::Div => VerificationPrimitiveOperator::Divide,
                    typed::PrimOp::Rem => VerificationPrimitiveOperator::Remainder,
                    typed::PrimOp::BitAnd => VerificationPrimitiveOperator::BitwiseAnd,
                    typed::PrimOp::BitOr => VerificationPrimitiveOperator::BitwiseOr,
                    typed::PrimOp::BitXor => VerificationPrimitiveOperator::BitwiseXor,
                    typed::PrimOp::Eq => match is_float {
                        true => VerificationPrimitiveOperator::FloatEqual,
                        false => VerificationPrimitiveOperator::StructuralEqual,
                    },
                    typed::PrimOp::Ne => match is_float {
                        true => VerificationPrimitiveOperator::FloatNotEqual,
                        false => VerificationPrimitiveOperator::StructuralNotEqual,
                    },
                    typed::PrimOp::Lt => VerificationPrimitiveOperator::LessThan,
                    typed::PrimOp::Le => VerificationPrimitiveOperator::LessThanOrEqual,
                    typed::PrimOp::Gt => VerificationPrimitiveOperator::GreaterThan,
                    typed::PrimOp::Ge => VerificationPrimitiveOperator::GreaterThanOrEqual,
                };
                VerificationExpressionKind::Primitive {
                    operator,
                    primitive: *prim,
                    arguments: args.iter().map(|a| self.lower_expression(a)).collect(),
                }
            }
            typed::ExprKind::Unary { op, prim: _, arg } => {
                let operator = match op {
                    typed::UnaryOp::Neg => VerificationUnaryOperator::Negate,
                    typed::UnaryOp::BitNot => VerificationUnaryOperator::BitwiseNot,
                    typed::UnaryOp::Not => VerificationUnaryOperator::LogicalNot,
                };
                VerificationExpressionKind::Unary {
                    operator,
                    operand: Box::new(self.lower_expression(arg)),
                }
            }
            typed::ExprKind::Template { parts } => {
                return self.lower_template(parts, type_, span);
            }
            typed::ExprKind::CtxLit { .. } => VerificationExpressionKind::Unsupported {
                reason: "context literal",
            },
            typed::ExprKind::CtxGet { .. } => VerificationExpressionKind::Unsupported {
                reason: "context field read",
            },
            typed::ExprKind::CtxCall { .. } => VerificationExpressionKind::Unsupported {
                reason: "context constructor call",
            },
            typed::ExprKind::Intrinsic { .. } => VerificationExpressionKind::Unsupported {
                reason: "runtime intrinsic",
            },
            typed::ExprKind::FuncRef(_)
            | typed::ExprKind::CallFunc { .. }
            | typed::ExprKind::Loop { .. }
            | typed::ExprKind::Continue { .. }
            | typed::ExprKind::Closure { .. } => VerificationExpressionKind::Unsupported {
                reason: "post-monomorphization expression",
            },
            typed::ExprKind::Error => VerificationExpressionKind::Unsupported {
                reason: "type error placeholder",
            },
        };
        VerificationExpression::new(kind, type_, span)
    }

    /// Lower `S { ..base, f2: e2, f1: e1 }` in strict written evaluation order
    /// via ANF `Let` bindings so traps and `fs` writes occur identically to JS/LLVM.
    fn lower_struct_update(
        &mut self,
        constructor: TyConId,
        base: &typed::Expr,
        updates: &[(FieldId, typed::Expr)],
        result_ty: Ty,
        type_: VerificationType,
        span: Span,
    ) -> VerificationExpression {
        let base_type = lower_type(self.checked, base.ty);
        let base_expr = self.lower_expression(base);
        let base_variable = self.alloc_variable(
            "struct_update_base".to_string(),
            base_type.clone(),
            base.span,
        );

        let mut bindings: Vec<(VariableId, VerificationType, VerificationExpression, Span)> =
            Vec::with_capacity(updates.len().saturating_add(1));
        bindings.push((base_variable, base_type.clone(), base_expr, base.span));

        let mut updated_map: HashMap<FieldId, (VariableId, VerificationType, Span)> =
            HashMap::new();
        for (order_index, (field_id, value_expr)) in updates.iter().enumerate() {
            let value_type = lower_type(self.checked, value_expr.ty);
            let lowered_value = self.lower_expression(value_expr);
            let variable = self.alloc_variable(
                format!("struct_update_field_{order_index}"),
                value_type.clone(),
                value_expr.span,
            );
            bindings.push((variable, value_type.clone(), lowered_value, value_expr.span));
            updated_map.insert(*field_id, (variable, value_type, value_expr.span));
        }

        let (type_arguments, raw_targs): (Vec<VerificationType>, &[Ty]) = match result_ty.kind() {
            TyKind::Con(_, args) => (
                args.iter().map(|t| lower_type(self.checked, *t)).collect(),
                args,
            ),
            TyKind::Var(_)
            | TyKind::Param(_)
            | TyKind::Array(_)
            | TyKind::Tuple(_)
            | TyKind::Fn(..)
            | TyKind::Unit
            | TyKind::Ctx(..)
            | TyKind::SelfTy
            | TyKind::Error => (Vec::new(), &[]),
        };
        let decl_fields = self.checked.tables.tycon(constructor).fields().clone();
        let mut fields = Vec::with_capacity(decl_fields.len());
        for (field_id, field_info) in decl_fields.entries() {
            if let Some(&(variable, ref var_type, var_span)) = updated_map.get(&field_id) {
                fields.push(VerificationExpression::new(
                    VerificationExpressionKind::Variable(variable),
                    var_type.clone(),
                    var_span,
                ));
            } else {
                let concrete_field_ty = buri_semantics::compiler::semantics::types::substitute(
                    &field_info.ty,
                    raw_targs,
                    None,
                );
                fields.push(VerificationExpression::new(
                    VerificationExpressionKind::Field {
                        base: Box::new(VerificationExpression::new(
                            VerificationExpressionKind::Variable(base_variable),
                            base_type.clone(),
                            span,
                        )),
                        field_index: field_id,
                    },
                    lower_type(self.checked, concrete_field_ty),
                    span,
                ));
            }
        }

        let mut body = VerificationExpression::new(
            VerificationExpressionKind::Struct {
                constructor,
                type_arguments,
                fields,
            },
            type_.clone(),
            span,
        );
        for (variable, var_type, value_expr, bind_span) in bindings.into_iter().rev() {
            body = VerificationExpression::new(
                VerificationExpressionKind::Let {
                    pattern: VerificationPattern {
                        kind: VerificationPatternKind::Bind {
                            variable,
                            subpattern: None,
                        },
                        type_: var_type,
                        span: bind_span,
                    },
                    value: Box::new(value_expr),
                    body: Box::new(body),
                },
                type_.clone(),
                span,
            );
        }
        body
    }

    /// Lower template string holes in left-to-right order so any traps or effects
    /// inside holes are verified, yielding an opaque string value.
    fn lower_template(
        &mut self,
        parts: &[typed::TemplatePart],
        type_: VerificationType,
        span: Span,
    ) -> VerificationExpression {
        let mut hole_expressions = Vec::new();
        for part in parts {
            match part {
                typed::TemplatePart::Text(_) => {}
                typed::TemplatePart::Hole(expr)
                | typed::TemplatePart::Shown { value: expr, .. } => {
                    hole_expressions.push(self.lower_expression(expr));
                }
            }
        }
        let mut body = VerificationExpression::new(
            VerificationExpressionKind::Call {
                callee: VerificationCallee::Opaque {
                    reason: "string template",
                },
                arguments: Vec::new(),
            },
            type_.clone(),
            span,
        );
        for hole in hole_expressions.into_iter().rev() {
            let hole_type = hole.type_.clone();
            let hole_span = hole.span;
            body = VerificationExpression::new(
                VerificationExpressionKind::Let {
                    pattern: VerificationPattern {
                        kind: VerificationPatternKind::Wildcard,
                        type_: hole_type,
                        span: hole_span,
                    },
                    value: Box::new(hole),
                    body: Box::new(body),
                },
                type_.clone(),
                span,
            );
        }
        body
    }

    fn lower_block(
        &mut self,
        stmts: &[typed::Stmt],
        tail: Option<&typed::Expr>,
        type_: VerificationType,
        span: Span,
    ) -> VerificationExpression {
        let mut current = match tail {
            Some(expr) => self.lower_expression(expr),
            None => VerificationExpression::new(
                VerificationExpressionKind::Literal(VerificationLiteral::Unit),
                VerificationType::Unit,
                span,
            ),
        };
        for stmt in stmts.iter().rev() {
            match stmt {
                typed::Stmt::Let {
                    pattern,
                    value,
                    span: stmt_span,
                } => {
                    let lowered_value = self.lower_expression(value);
                    let lowered_pattern = self.lower_pattern(pattern);
                    current = VerificationExpression::new(
                        VerificationExpressionKind::Let {
                            pattern: lowered_pattern,
                            value: Box::new(lowered_value),
                            body: Box::new(current),
                        },
                        type_.clone(),
                        *stmt_span,
                    );
                }
                typed::Stmt::Expr(expr) => {
                    let lowered_value = self.lower_expression(expr);
                    let value_type = lowered_value.type_.clone();
                    let value_span = lowered_value.span;
                    current = VerificationExpression::new(
                        VerificationExpressionKind::Let {
                            pattern: VerificationPattern {
                                kind: VerificationPatternKind::Wildcard,
                                type_: value_type,
                                span: value_span,
                            },
                            value: Box::new(lowered_value),
                            body: Box::new(current),
                        },
                        type_.clone(),
                        value_span,
                    );
                }
            }
        }
        current
    }

    fn lower_pattern(&mut self, pattern: &typed::Pattern) -> VerificationPattern {
        let type_ = lower_type(self.checked, pattern.ty);
        let span = pattern.span;
        let kind = match &pattern.kind {
            typed::PatKind::Wild => VerificationPatternKind::Wildcard,
            typed::PatKind::Bind { local, sub } => {
                let variable = self.lookup_local(*local, pattern.ty, span);
                let subpattern = sub.as_ref().map(|s| Box::new(self.lower_pattern(s)));
                VerificationPatternKind::Bind {
                    variable,
                    subpattern,
                }
            }
            typed::PatKind::Int(magnitude, negative) => {
                let width = integer_width_of_type(self.checked, pattern.ty);
                VerificationPatternKind::Literal(VerificationLiteral::Integer {
                    magnitude: magnitude.get(),
                    negative: *negative,
                    width,
                })
            }
            typed::PatKind::Float(value) => {
                VerificationPatternKind::Literal(VerificationLiteral::Float(*value))
            }
            typed::PatKind::Number { prim, value } => match value {
                typed::NumberLit::Int(magnitude, negative) => {
                    VerificationPatternKind::Literal(VerificationLiteral::Integer {
                        magnitude: magnitude.get(),
                        negative: *negative,
                        width: *prim,
                    })
                }
                typed::NumberLit::Float(value) => {
                    VerificationPatternKind::Literal(VerificationLiteral::Float(*value))
                }
            },
            typed::PatKind::Str(text) => VerificationPatternKind::Literal(
                VerificationLiteral::String(text.as_str().to_string()),
            ),
            typed::PatKind::Char(value) => {
                VerificationPatternKind::Literal(VerificationLiteral::Character(*value))
            }
            typed::PatKind::Bool(value) => {
                VerificationPatternKind::Literal(VerificationLiteral::Boolean(*value))
            }
            typed::PatKind::Unit => VerificationPatternKind::Literal(VerificationLiteral::Unit),
            typed::PatKind::Tuple(elements) => VerificationPatternKind::Tuple(
                elements.iter().map(|e| self.lower_pattern(e)).collect(),
            ),
            typed::PatKind::Struct { con, fields } => VerificationPatternKind::Struct {
                constructor: *con,
                fields: fields
                    .iter()
                    .map(|f| VerificationFieldPattern {
                        field_index: f.index,
                        pattern: self.lower_pattern(&f.pattern),
                    })
                    .collect(),
            },
            typed::PatKind::Variant {
                con,
                variant,
                fields,
            } => VerificationPatternKind::Variant {
                constructor: *con,
                variant_tag: *variant,
                fields: fields
                    .iter()
                    .map(|f| VerificationFieldPattern {
                        field_index: f.index,
                        pattern: self.lower_pattern(&f.pattern),
                    })
                    .collect(),
            },
            typed::PatKind::Array { elem, elems, rest } => VerificationPatternKind::Array {
                element_type: lower_type(self.checked, *elem),
                elements: elems.iter().map(|e| self.lower_pattern(e)).collect(),
                rest: match rest {
                    typed::ArrayRest::None => VerificationArrayRest::None,
                    typed::ArrayRest::Ignored => VerificationArrayRest::Ignored,
                    typed::ArrayRest::Bound(local_id) => {
                        let variable = self.lookup_local(*local_id, pattern.ty, span);
                        VerificationArrayRest::Bound(variable)
                    }
                },
            },
            typed::PatKind::Or(alternatives) => VerificationPatternKind::Or(
                alternatives.iter().map(|a| self.lower_pattern(a)).collect(),
            ),
            typed::PatKind::Error => VerificationPatternKind::Unsupported {
                reason: "pattern error placeholder",
            },
        };
        VerificationPattern { kind, type_, span }
    }
}

fn lower_function(checked: &Checked, function_id: FnId) -> VerificationFunction {
    let info = checked.tables.fn_info(function_id);
    let mut lowerer = Lowerer::new(checked);

    let (parameters, body, needs_verification) =
        if let Some(body) = checked.bodies.get(&function_id) {
            lowerer.seed_locals(&body.locals);
            let params: Vec<VariableId> = body
                .params
                .iter()
                .map(|p| lowerer.lookup_local(*p, Ty::ERROR, info.span))
                .collect();
            let lowered_body = lowerer.lower_expression(&body.expr);
            (params, Some(lowered_body), body.needs_verify)
        } else {
            match checked.fn_contracts.get(&function_id) {
                Some(contracts) => {
                    lowerer.seed_locals(&contracts.locals);
                    let params: Vec<VariableId> = contracts
                        .params
                        .iter()
                        .map(|p| lowerer.lookup_local(*p, Ty::ERROR, info.span))
                        .collect();
                    let has_bodyless_contract = match (
                        !contracts.ensures.is_empty(),
                        !contracts.on_crash.is_empty(),
                    ) {
                        (false, false) => false,
                        _ => true,
                    };
                    (params, None, has_bodyless_contract)
                }
                None => (Vec::new(), None, false),
            }
        };

    let mut return_variable = None;
    let mut requires = Vec::new();
    let mut ensures = Vec::new();
    let mut on_crash = Vec::new();
    let mut recurses = None;
    let mut terminates = None;

    if let Some(contracts) = checked.fn_contracts.get(&function_id) {
        // Map contract parameter locals to the same VariableIds as the function's parameters.
        let mut contract_lowerer = Lowerer::new(checked);
        contract_lowerer.locals = std::mem::take(&mut lowerer.locals);
        contract_lowerer.next_variable = lowerer.next_variable;
        for (index, &contract_param) in contracts.params.iter().enumerate() {
            match parameters.get(index) {
                Some(&param_var) => {
                    contract_lowerer.local_map.insert(contract_param, param_var);
                }
                None => {}
            }
        }
        for (local_id, local_info) in contracts.locals.entries() {
            if !contract_lowerer.local_map.contains_key(&local_id) {
                let variable = contract_lowerer.alloc_variable(
                    local_info.name.as_str().to_string(),
                    lower_type(checked, local_info.ty),
                    local_info.span,
                );
                contract_lowerer.local_map.insert(local_id, variable);
            }
        }
        return_variable = contracts
            .ret_local
            .and_then(|l| contract_lowerer.local_map.get(&l).copied());
        requires = contracts
            .requires
            .iter()
            .map(|c| contract_lowerer.lower_clause(c))
            .collect();
        ensures = contracts
            .ensures
            .iter()
            .map(|c| contract_lowerer.lower_clause(c))
            .collect();
        on_crash = contracts
            .on_crash
            .iter()
            .map(|c| contract_lowerer.lower_clause(c))
            .collect();
        recurses = contracts
            .recurses
            .as_ref()
            .map(|r| VerificationRecurseClause {
                name: r.name.clone(),
                expression: contract_lowerer.lower_expression(&r.expr),
                direction: r.dir,
                span: r.span,
            });
        terminates = contracts
            .terminates
            .as_ref()
            .map(|t| contract_lowerer.lower_clause(t));
        lowerer.locals = contract_lowerer.locals;
    }

    let return_type = lower_type(checked, info.ret);
    let mentions_struct_contract = match needs_verification {
        true => true,
        false => match body
            .as_ref()
            .is_some_and(|b| expr_constructs_contract_struct(b, checked))
        {
            true => true,
            false => type_mentions_transition_struct(&return_type, checked),
        },
    };

    let is_pure = {
        let no_effect_bounds = info.generics.iter().all(|g| {
            g.bounds
                .iter()
                .all(|t| !checked.tables.trait_(*t).is_effect)
        });
        let no_effect_params = info.params.iter().all(|p| {
            match (
                p.role == buri_semantics::compiler::semantics::types::ParamRole::Ctx,
                checked.tables.is_effect_carrying(&p.ty, &info.generics),
                checked.tables.may_carry_effect(&p.ty, &info.generics),
            ) {
                (false, false, false) => true,
                _ => false,
            }
        });
        match (
            body.is_some(),
            !info.intrinsic,
            no_effect_bounds,
            no_effect_params,
        ) {
            (true, true, true, true) => true,
            _ => false,
        }
    };
    VerificationFunction {
        id: function_id,
        module: info.module,
        name: info.name.clone(),
        type_params: info.generics.len(),
        span: info.span,
        parameters,
        return_variable,
        locals: lowerer.locals,
        return_type,
        body,
        requires,
        ensures,
        on_crash,
        recurses,
        terminates,
        is_trait_implementation: info.impl_of.is_some(),
        is_stdlib: [
            checked.list_module,
            checked.str_module,
            checked.set_module,
            checked.map_module,
            checked.ordered_map_module,
            checked.option_module,
            checked.result_module,
            checked.path_module,
            checked.fs_module,
        ]
        .contains(&Some(info.module)),
        is_pure,
        needs_verification: mentions_struct_contract,
    }
}

fn expr_constructs_contract_struct(expr: &VerificationExpression, checked: &Checked) -> bool {
    match &expr.kind {
        VerificationExpressionKind::Struct {
            constructor,
            fields,
            ..
        } => match checked.struct_invariants.contains_key(constructor) {
            true => true,
            false => fields
                .iter()
                .any(|f| expr_constructs_contract_struct(f, checked)),
        },
        VerificationExpressionKind::Let { value, body, .. } => {
            match expr_constructs_contract_struct(value, checked) {
                true => true,
                false => expr_constructs_contract_struct(body, checked),
            }
        }
        VerificationExpressionKind::If {
            condition,
            then_branch,
            else_branch,
        } => match expr_constructs_contract_struct(condition, checked) {
            true => true,
            false => match expr_constructs_contract_struct(then_branch, checked) {
                true => true,
                false => expr_constructs_contract_struct(else_branch, checked),
            },
        },
        VerificationExpressionKind::Match { scrutinee, arms } => {
            match expr_constructs_contract_struct(scrutinee, checked) {
                true => true,
                false => arms.iter().any(|arm| {
                    match arm
                        .guard
                        .as_ref()
                        .is_some_and(|g| expr_constructs_contract_struct(g, checked))
                    {
                        true => true,
                        false => expr_constructs_contract_struct(&arm.body, checked),
                    }
                }),
            }
        }
        VerificationExpressionKind::Call { arguments, .. }
        | VerificationExpressionKind::Primitive { arguments, .. }
        | VerificationExpressionKind::Tuple(arguments)
        | VerificationExpressionKind::Array {
            elements: arguments,
            ..
        }
        | VerificationExpressionKind::Enum {
            fields: arguments, ..
        } => arguments
            .iter()
            .any(|a| expr_constructs_contract_struct(a, checked)),
        VerificationExpressionKind::Unary { operand, .. }
        | VerificationExpressionKind::Field { base: operand, .. }
        | VerificationExpressionKind::TupleIndex { base: operand, .. }
        | VerificationExpressionKind::Try { base: operand, .. }
        | VerificationExpressionKind::Old(operand)
        | VerificationExpressionKind::Lambda { body: operand, .. } => {
            expr_constructs_contract_struct(operand, checked)
        }
        VerificationExpressionKind::Index {
            base: left,
            index: right,
            ..
        }
        | VerificationExpressionKind::And { left, right }
        | VerificationExpressionKind::Or { left, right } => {
            match expr_constructs_contract_struct(left, checked) {
                true => true,
                false => expr_constructs_contract_struct(right, checked),
            }
        }
        VerificationExpressionKind::Forall {
            condition, body, ..
        } => match condition
            .as_ref()
            .is_some_and(|c| expr_constructs_contract_struct(c, checked))
        {
            true => true,
            false => expr_constructs_contract_struct(body, checked),
        },
        VerificationExpressionKind::Literal(_)
        | VerificationExpressionKind::Variable(_)
        | VerificationExpressionKind::Constant(_)
        | VerificationExpressionKind::FunctionReference { .. }
        | VerificationExpressionKind::Unsupported { .. } => false,
    }
}

fn type_mentions_transition_struct(ty: &VerificationType, checked: &Checked) -> bool {
    let mut visiting = HashSet::new();
    type_mentions_transition_struct_inner(ty, checked, &mut visiting)
}

fn type_mentions_transition_struct_inner(
    ty: &VerificationType,
    checked: &Checked,
    visiting: &mut HashSet<TyConId>,
) -> bool {
    match ty {
        VerificationType::Constructed {
            constructor,
            type_arguments,
        } => match checked
            .struct_invariants
            .get(constructor)
            .is_some_and(|s| !s.transitions.is_empty())
        {
            true => true,
            false => {
                match type_arguments
                    .iter()
                    .any(|a| type_mentions_transition_struct_inner(a, checked, visiting))
                {
                    true => return true,
                    false => {}
                }
                match visiting.insert(*constructor) {
                    false => false,
                    true => {
                        let found = match &checked.tables.tycon(*constructor).def {
                            TyDef::Struct { fields, .. } => fields.iter().any(|f| {
                                let lowered = lower_type(checked, f.ty);
                                type_mentions_transition_struct_inner(&lowered, checked, visiting)
                            }),
                            TyDef::Enum { variants } => variants.iter().any(|v| {
                                v.fields.iter().any(|f| {
                                    let lowered = lower_type(checked, f.ty);
                                    type_mentions_transition_struct_inner(
                                        &lowered, checked, visiting,
                                    )
                                })
                            }),
                            TyDef::Prim(_) => false,
                        };
                        visiting.remove(constructor);
                        found
                    }
                }
            }
        },
        VerificationType::Tuple(elements) => elements
            .iter()
            .any(|e| type_mentions_transition_struct_inner(e, checked, visiting)),
        VerificationType::Array(elem) => {
            type_mentions_transition_struct_inner(elem, checked, visiting)
        }
        VerificationType::Function {
            parameters,
            return_type,
        } => match parameters
            .iter()
            .any(|p| type_mentions_transition_struct_inner(p, checked, visiting))
        {
            true => true,
            false => type_mentions_transition_struct_inner(return_type, checked, visiting),
        },
        VerificationType::Context { type_arguments, .. } => type_arguments
            .iter()
            .any(|a| type_mentions_transition_struct_inner(a, checked, visiting)),
        VerificationType::Primitive(_)
        | VerificationType::Parameter(_)
        | VerificationType::Unit
        | VerificationType::SelfType
        | VerificationType::Unknown => false,
    }
}

fn lower_constant(
    checked: &Checked,
    constant_id: buri_semantics::compiler::semantics::types::ConstId,
    expr: &typed::Expr,
) -> VerificationConstant {
    let info = checked.tables.const_(constant_id);
    let mut lowerer = Lowerer::new(checked);
    match checked.const_locals.get(&constant_id) {
        Some(locals) => lowerer.seed_locals(locals),
        None => {}
    }
    let body = lowerer.lower_expression(expr);
    VerificationConstant {
        id: constant_id,
        module: info.module,
        name: info.name.clone(),
        span: info.span,
        locals: lowerer.locals,
        type_: lower_type(checked, info.ty),
        body,
        needs_verification: info.needs_verify,
    }
}

fn lower_struct(checked: &Checked, con_id: TyConId) -> VerificationStruct {
    let tycon = checked.tables.tycon(con_id);
    let field_types: Vec<VerificationType> = tycon
        .fields()
        .iter()
        .map(|f| lower_type(checked, f.ty))
        .collect();
    let self_ty = Ty::con(con_id, []);
    let has_structural_equality = type_has_structural_equality(checked, self_ty);
    let is_flags = con_is_flags(checked, con_id);

    let mut lowerer = Lowerer::new(checked);
    let (self_variable, invariants, transitions) =
        if let Some(struct_inv) = checked.struct_invariants.get(&con_id) {
            lowerer.seed_locals(&struct_inv.locals);
            let self_var = lowerer.lookup_local(struct_inv.self_local, self_ty, tycon.span);
            let invariants = struct_inv
                .clauses
                .iter()
                .map(|c| lowerer.lower_clause(c))
                .collect();
            let transitions = struct_inv
                .transitions
                .iter()
                .map(|c| lowerer.lower_clause(c))
                .collect();
            (Some(self_var), invariants, transitions)
        } else {
            (None, Vec::new(), Vec::new())
        };

    VerificationStruct {
        id: con_id,
        module: tycon.module,
        name: tycon.name.clone(),
        span: tycon.span,
        type_params: tycon.generics.len(),
        self_variable,
        locals: lowerer.locals,
        field_types,
        invariants,
        transitions,
        has_structural_equality,
        is_flags,
    }
}

fn lower_refinement(checked: &Checked, refinement: &typed::Refinement) -> VerificationRefinement {
    let project = refinement.project.as_ref().map(|proj| {
        let mut lowerer = Lowerer::new(checked);
        lowerer.seed_locals(&proj.locals);
        let parameters = proj
            .params
            .iter()
            .map(|p| lowerer.lookup_local(*p, Ty::ERROR, proj.span))
            .collect();
        let body = lowerer.lower_expression(&proj.body);
        VerificationRefinementProject {
            locals: lowerer.locals,
            parameters,
            state_parameter_index: proj.state_param,
            concrete_type: lower_type(checked, proj.concrete_ty),
            abstract_type: lower_type(checked, proj.abstract_ty),
            body,
            span: proj.span,
        }
    });

    let obligations = refinement
        .obligations
        .iter()
        .map(|ob| {
            let mut lowerer = Lowerer::new(checked);
            lowerer.project_local = ob.project_local;
            lowerer.seed_locals(&ob.locals);
            let parameters = ob
                .params
                .iter()
                .map(|p| lowerer.lookup_local(*p, Ty::ERROR, ob.span))
                .collect();
            let requires = ob
                .requires
                .iter()
                .map(|c| lowerer.lower_clause(c))
                .collect();
            let kind = match &ob.kind {
                typed::RefinementObligationKind::InitMapsTo {
                    concrete,
                    abstract_,
                } => VerificationRefinementObligationKind::InitMapsTo {
                    concrete: lowerer.lower_expression(concrete),
                    abstract_: lowerer.lower_expression(abstract_),
                },
                typed::RefinementObligationKind::InitEnsures { pred } => {
                    VerificationRefinementObligationKind::InitEnsures {
                        predicate: lowerer.lower_expression(pred),
                    }
                }
                typed::RefinementObligationKind::StepMapsTo {
                    concrete,
                    abstract_,
                } => VerificationRefinementObligationKind::StepMapsTo {
                    concrete: lowerer.lower_expression(concrete),
                    abstract_: lowerer.lower_expression(abstract_),
                },
                typed::RefinementObligationKind::StepEnsures { pred } => {
                    VerificationRefinementObligationKind::StepEnsures {
                        predicate: lowerer.lower_expression(pred),
                    }
                }
                typed::RefinementObligationKind::Internal {
                    state_param,
                    concrete,
                    decreases,
                } => VerificationRefinementObligationKind::Internal {
                    state_parameter_index: *state_param,
                    concrete: lowerer.lower_expression(concrete),
                    decreases: decreases.as_ref().map(|d| lowerer.lower_clause(d)),
                },
            };
            VerificationRefinementObligation {
                name: ob.name.clone(),
                span: ob.span,
                locals: lowerer.locals,
                parameters,
                requires,
                kind,
            }
        })
        .collect();

    VerificationRefinement {
        name: refinement.name.clone(),
        module: refinement.module,
        span: refinement.span,
        project,
        obligations,
    }
}

fn classify_known_function(checked: &Checked, function_id: FnId) -> Option<KnownOperation> {
    let info = checked.tables.fn_info(function_id);
    match info.impl_of {
        Some((trait_id, method)) => match classify_fs_trait_method(checked, trait_id, method) {
            Some(fs_op) => return Some(KnownOperation::FileSystem(fs_op)),
            None => {}
        },
        None => {}
    }
    let module = Some(info.module);
    let name = info.name.as_str();
    if checked.list_module == module {
        return Some(KnownOperation::List(match name {
            "length" => ListOperation::Length,
            "isEmpty" => ListOperation::IsEmpty,
            "get" => ListOperation::Get,
            "at" => ListOperation::At,
            "push" => ListOperation::Push,
            "pushFront" => ListOperation::PushFront,
            "concat" => ListOperation::Concat,
            "reverse" => ListOperation::Reverse,
            "take" => ListOperation::Take,
            "drop" => ListOperation::Drop,
            "slice" => ListOperation::Slice,
            "fold" => ListOperation::Fold,
            "foldCtx" => ListOperation::FoldCtx,
            "filter" => ListOperation::Filter,
            "filterCtx" => ListOperation::FilterCtx,
            "map" => ListOperation::Map,
            "mapCtx" => ListOperation::MapCtx,
            _ => return None,
        }));
    }
    if checked.str_module == module {
        return Some(KnownOperation::String(match name {
            "length" => StringOperation::Length,
            "isEmpty" => StringOperation::IsEmpty,
            _ => return None,
        }));
    }
    match checked.set_module == module {
        true => {
            return Some(KnownOperation::Set(match name {
                "empty" => SetOperation::Empty,
                "has" => SetOperation::Has,
                "insert" => SetOperation::Insert,
                "remove" => SetOperation::Remove,
                "union" => SetOperation::Union,
                "intersect" => SetOperation::Intersect,
                "difference" => SetOperation::Difference,
                "length" => SetOperation::Length,
                "isEmpty" => SetOperation::IsEmpty,
                _ => return None,
            }));
        }
        false => {}
    }
    match (
        checked.map_module == module,
        checked.ordered_map_module == module,
    ) {
        (true, _) | (_, true) => {
            return Some(KnownOperation::Map(match name {
                "empty" => MapOperation::Empty,
                "get" => MapOperation::Get,
                "has" => MapOperation::Has,
                "insert" => MapOperation::Insert {
                    structural_key_eq: false,
                },
                "remove" => MapOperation::Remove {
                    structural_key_eq: false,
                },
                "length" => MapOperation::Length,
                "isEmpty" => MapOperation::IsEmpty,
                _ => return None,
            }));
        }
        (false, false) => {}
    }
    if checked.option_module == module {
        return Some(KnownOperation::Option(match name {
            "withDefault" => OptionOperation::WithDefault,
            "isSome" => OptionOperation::IsSome,
            "isNone" => OptionOperation::IsNone,
            _ => return None,
        }));
    }
    if checked.result_module == module {
        return Some(KnownOperation::Result(match name {
            "isOk" => ResultOperation::IsOk,
            "isErr" => ResultOperation::IsErr,
            _ => return None,
        }));
    }
    if checked.path_module == module {
        return match name {
            "parent" => Some(KnownOperation::Path(PathOperation::Parent)),
            _ => None,
        };
    }
    if checked.fs_module == module {
        return Some(KnownOperation::FileSystem(match name {
            "writeText" | "writeBytes" | "append" => FileSystemOperation::WriteArgument(1),
            "copyFile" => FileSystemOperation::WriteArgument(2),
            "remove" | "removeDir" | "makeDir" => FileSystemOperation::DirMutateArgument(1),
            "rename" => FileSystemOperation::RenameArguments(1, 2),
            "writeAtomic" => FileSystemOperation::WriteAtomicArgument(1),
            "sync" | "syncFile" => FileSystemOperation::SyncArgument(1),
            _ => return None,
        }));
    }
    None
}

fn classify_fs_trait_method(
    checked: &Checked,
    trait_id: TraitId,
    method: MethodId,
) -> Option<FileSystemOperation> {
    let trait_info = checked.tables.trait_(trait_id);
    if checked.fs_module != Some(trait_info.module) || trait_info.name != "FileSystemWrite" {
        return None;
    }
    let method_name = trait_info.methods.get(method).name.as_str();
    Some(match method_name {
        "writeText" | "writeBytes" | "append" => FileSystemOperation::WriteArgument(1),
        "copyFile" => FileSystemOperation::WriteArgument(2),
        "remove" | "removeDir" | "makeDir" => FileSystemOperation::DirMutateArgument(1),
        "rename" => FileSystemOperation::RenameArguments(1, 2),
        "writeAtomic" => FileSystemOperation::WriteAtomicArgument(1),
        "syncFile" => FileSystemOperation::SyncArgument(1),
        _ => FileSystemOperation::WriteUnknown,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::PathBuf;

    use super::*;
    use buri_diagnostics::diagnostics::{Diagnostics, SourceMap};
    use buri_semantics::compiler::modules::{Loaded, ModuleData, Modules, Role};
    use buri_semantics::compiler::semantics::resolve::Checker;

    pub(crate) fn check_source_for_tests(source: &str) -> Checked {
        check_source(source)
    }

    fn check_source(source: &str) -> Checked {
        use buri_semantics::compiler::semantics::resolve::Bodies;
        use buri_semantics::compiler::standard_library;
        use buri_syntax::parsing::parser::Cache;

        let mut map = SourceMap::new();
        let mut cache = Cache::new();
        let mut modules = Modules::default();
        let mut by_path = HashMap::default();
        // Pre-order DFS matching `cli/src/compiler/modules.rs::load_std` so
        // fixed `TraitId` / `TyConId` constants in `builtins.rs` align exactly.
        let mut ordered: Vec<&'static str> = Vec::new();
        let mut visited: HashSet<&str> = HashSet::new();
        fn dfs<'a>(path: &'a str, visited: &mut HashSet<&'a str>, ordered: &mut Vec<&'static str>) {
            if !visited.insert(path) {
                return;
            }
            let Some(m) = standard_library::MODULES.iter().find(|m| m.path == path) else {
                return;
            };
            ordered.push(m.path);
            for line in m.source.lines() {
                let trimmed = line.trim();
                if let Some(rest) = trimmed.strip_prefix("from \"") {
                    if let Some((dep, _)) = rest.split_once('"') {
                        dfs(dep, visited, ordered);
                    }
                }
            }
        }
        for path in standard_library::prelude_modules().chain(standard_library::eager_modules()) {
            dfs(path, &mut visited, &mut ordered);
        }
        for m in standard_library::MODULES {
            let needle = format!("\"{}\"", m.path);
            if source.contains(&needle) {
                dfs(m.path, &mut visited, &mut ordered);
            }
        }
        for path in ordered {
            let std_mod = standard_library::MODULES
                .iter()
                .find(|m| m.path == path)
                .unwrap();
            let file = map.add(
                std_mod.path,
                PathBuf::from(std_mod.path),
                std_mod.source.to_string(),
            );
            let (ast, errors) = cache.parse(map.shared_text(file), file, true);
            assert!(
                errors.is_empty(),
                "std parse errors in {}: {:?}",
                std_mod.path,
                errors
            );
            let role = if standard_library::is_platform_module(std_mod.path) {
                Role::Platform
            } else {
                Role::Std
            };
            let id = modules.push(|id| ModuleData {
                id,
                path: std_mod.path.to_string(),
                file,
                role,
                ast,
                pkg: None,
                disk: None,
            });
            by_path.insert(std_mod.path.to_string(), id);
        }

        let file = map.add("test.buri", PathBuf::from("test.buri"), source.to_string());
        let (ast, errors) = cache.parse(map.shared_text(file), file, false);
        assert!(errors.is_empty(), "parse errors: {:?}", errors);
        let id = modules.push(|id| ModuleData {
            id,
            path: "//test/lib.buri".to_string(),
            file,
            role: Role::Source,
            ast,
            pkg: None,
            disk: None,
        });
        by_path.insert("//test/lib.buri".to_string(), id);
        let loaded = Loaded {
            modules,
            by_path,
            test_sources: Vec::new(),
            platform: None,
            entry: None,
            generated_rules: Vec::new(),
            custom: None,
            refused: Default::default(),
        };
        let mut diags = Diagnostics::new();
        let checked = Checker::new(&loaded, None, &mut diags)
            .checking(Bodies::In(vec![file]))
            .run();
        let file_errors: Vec<_> = diags
            .items
            .iter()
            .filter(|d| d.span.file == file && d.is_error())
            .collect();
        assert!(file_errors.is_empty(), "type errors: {file_errors:?}");
        checked
    }

    #[test]
    fn struct_update_lowers_to_anf_lets_and_struct() {
        let checked = check_source(
            "struct Triple { a: Int, b: Int, c: Int }
            fn swap_update(p: Triple, x: Int, y: Int): Triple {
                Triple { ..p, b: y + 1, a: x + 2 }
            }",
        );
        let program = lower_program(&checked);
        let func = program
            .functions
            .values()
            .find(|f| f.name == "swap_update")
            .expect("swap_update lowered");
        let body = func.body.as_ref().expect("body");

        // Outer Let binds base (`p`), next two Lets bind updated fields, inner body builds `Struct`.
        let VerificationExpressionKind::Let {
            value: base_val,
            body: after_base,
            ..
        } = &body.kind
        else {
            panic!("expected outer Let for base");
        };
        assert!(matches!(
            base_val.kind,
            VerificationExpressionKind::Variable(_)
        ));

        let VerificationExpressionKind::Let {
            value: first_update,
            body: after_first,
            ..
        } = &after_base.kind
        else {
            panic!("expected Let for first update");
        };
        assert!(matches!(
            first_update.kind,
            VerificationExpressionKind::Primitive {
                operator: VerificationPrimitiveOperator::Add,
                ..
            }
        ));

        let VerificationExpressionKind::Let {
            value: second_update,
            body: struct_expr,
            ..
        } = &after_first.kind
        else {
            panic!("expected Let for second update");
        };
        assert!(matches!(
            second_update.kind,
            VerificationExpressionKind::Primitive {
                operator: VerificationPrimitiveOperator::Add,
                ..
            }
        ));
        let VerificationExpressionKind::Struct { fields, .. } = &struct_expr.kind else {
            panic!("expected Struct after ANF Lets");
        };
        assert_eq!(fields.len(), 3);
        assert!(matches!(
            fields[2].kind,
            VerificationExpressionKind::Field { .. }
        ));
    }

    #[test]
    fn float_and_primitive_equality_are_distinguished() {
        let checked = check_source(
            "fn cmp_int(a: Int, b: Int): Bool { a == b }
            fn cmp_float(a: Float, b: Float): Bool { a == b }",
        );
        let program = lower_program(&checked);

        let cmp_int = program
            .functions
            .values()
            .find(|f| f.name == "cmp_int")
            .expect("cmp_int");
        assert!(matches!(
            cmp_int.body.as_ref().unwrap().kind,
            VerificationExpressionKind::Primitive {
                operator: VerificationPrimitiveOperator::StructuralEqual,
                ..
            }
        ));

        let cmp_float = program
            .functions
            .values()
            .find(|f| f.name == "cmp_float")
            .expect("cmp_float");
        assert!(matches!(
            cmp_float.body.as_ref().unwrap().kind,
            VerificationExpressionKind::Primitive {
                operator: VerificationPrimitiveOperator::FloatEqual,
                ..
            }
        ));
    }

    #[test]
    fn blocks_and_template_holes_flatten_to_let_chains() {
        let checked = check_source(
            "fn f(x: Int): Int {
                let a = x + 1;
                let b = a + 2;
                b
            }",
        );
        let program = lower_program(&checked);
        let func = program.functions.values().find(|f| f.name == "f").unwrap();
        let VerificationExpressionKind::Let { body: inner, .. } = &func.body.as_ref().unwrap().kind
        else {
            panic!("expected outer Let");
        };
        assert!(matches!(inner.kind, VerificationExpressionKind::Let { .. }));
    }

    #[test]
    fn contracts_share_parameter_variable_ids_with_body() {
        let checked = check_source(
            "fn inc(x: Int): Int
                requires (x >= 0)
                ensures (return > old(x))
            {
                x + 1
            }",
        );
        let program = lower_program(&checked);
        let func = program
            .functions
            .values()
            .find(|f| f.name == "inc")
            .unwrap();
        assert_eq!(func.parameters.len(), 1);
        assert!(func.return_variable.is_some());
        assert_eq!(func.requires.len(), 1);
        assert_eq!(func.ensures.len(), 1);

        let param_var = func.parameters[0];
        let VerificationExpressionKind::Primitive { arguments, .. } =
            &func.requires[0].expression.kind
        else {
            panic!("expected comparison in requires");
        };
        assert!(matches!(
            arguments[0].kind,
            VerificationExpressionKind::Variable(v) if v == param_var
        ));
    }

    #[test]
    fn struct_equality_rejects_float_fields() {
        let checked = check_source(
            "struct Good { x: Int }
            struct HasFloat { f: Float }",
        );
        let program = lower_program(&checked);
        let has_float = program
            .structs
            .values()
            .find(|s| s.name == "HasFloat")
            .expect("HasFloat");
        assert!(!has_float.has_structural_equality);
    }

    #[test]
    fn template_holes_lower_in_left_to_right_order() {
        let checked = check_source("fn placeholder(): Int { 0 }");
        let mut lowerer = Lowerer::new(&checked);
        let hole_a = typed::Expr::new(
            typed::ExprKind::Int(typed::Magnitude::new(1), false),
            Ty::UNIT,
            Span::NONE,
        );
        let hole_b = typed::Expr::new(
            typed::ExprKind::Int(typed::Magnitude::new(2), false),
            Ty::UNIT,
            Span::NONE,
        );
        let template = typed::Expr::new(
            typed::ExprKind::Template {
                parts: vec![
                    typed::TemplatePart::Hole(hole_a),
                    typed::TemplatePart::Hole(hole_b),
                ],
            },
            Ty::UNIT,
            Span::NONE,
        );
        let lowered = lowerer.lower_expression(&template);
        let VerificationExpressionKind::Let {
            value: first_hole,
            body: after_first,
            ..
        } = &lowered.kind
        else {
            panic!("expected Let for first template hole");
        };
        assert!(matches!(
            first_hole.kind,
            VerificationExpressionKind::Literal(VerificationLiteral::Integer { magnitude: 1, .. })
        ));
        let VerificationExpressionKind::Let {
            value: second_hole,
            body: result,
            ..
        } = &after_first.kind
        else {
            panic!("expected Let for second template hole");
        };
        assert!(matches!(
            second_hole.kind,
            VerificationExpressionKind::Literal(VerificationLiteral::Integer { magnitude: 2, .. })
        ));
        assert!(matches!(
            result.kind,
            VerificationExpressionKind::Call {
                callee: VerificationCallee::Opaque {
                    reason: "string template"
                },
                ..
            }
        ));
    }

    #[test]
    fn forall_preserves_condition_and_try_stays_explicit() {
        let checked = check_source(
            "fn bounded(n: Int): Bool
                ensures (forall (i: Int) (0 <= i && i < n => i >= 0))
            {
                true
            }
            fn unwrap_opt(x: Option<Int>): Option<Int> {
                let v = x?;
                .Some(v + 1)
            }",
        );
        let program = lower_program(&checked);
        let bounded = program
            .functions
            .values()
            .find(|f| f.name == "bounded")
            .expect("bounded");
        let VerificationExpressionKind::Forall { condition, .. } =
            &bounded.ensures[0].expression.kind
        else {
            panic!("expected Forall in ensures");
        };
        assert!(condition.is_some());

        let unwrap_opt = program
            .functions
            .values()
            .find(|f| f.name == "unwrap_opt")
            .expect("unwrap_opt");
        let VerificationExpressionKind::Let { value, .. } =
            &unwrap_opt.body.as_ref().expect("body").kind
        else {
            panic!("expected Let");
        };
        assert!(matches!(
            value.kind,
            VerificationExpressionKind::Try {
                kind: VerificationTryKind::Option,
                ..
            }
        ));
    }
}
