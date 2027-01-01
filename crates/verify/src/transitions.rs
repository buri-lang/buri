//! Struct `transition` verification over [`VerificationProgram`].
//!
//! Checks that any function returning a `transition`-bearing struct `S`
//! (directly, or wrapped in `Result`/`Option`/tuples) satisfies `S`'s
//! `transition` clauses relative to at least one input parameter of type `S`.
//! Unextractable return containers (e.g. `[S]`, `Fn() -> S`) fail closed.

use buri_semantics::compiler::semantics::types::TyConId;

use crate::cert::{Fact, Term};
use crate::ir::{VerificationProgram, VerificationType};

/// How to extract a `transition`-bearing struct from a function's return value.
#[derive(Clone, Debug)]
pub enum ReturnExtraction {
    /// Return value directly has type `S`.
    Direct(TyConId),
    /// Return value is a tuple containing extractable element(s) at `index`.
    TupleElement {
        element_index: usize,
        inner: Box<ReturnExtraction>,
    },
    /// Return value is `Option<Inner>` or `Result<Inner, E>` (payload at variant 0, field 0).
    SuccessPayload {
        constructor: TyConId,
        inner: Box<ReturnExtraction>,
    },
}

/// Result of inspecting a function's return type for `transition`-bearing structs.
#[derive(Clone, Debug, Default)]
pub struct ReturnTransitionPlan {
    pub extractions: Vec<ReturnExtraction>,
    /// Structs with `transition` clauses buried inside unextractable containers
    /// (lists, closures, user enums) — must fail closed.
    pub unextractable: Vec<TyConId>,
}

/// Build the extraction plan for `return_type` against `program`.
pub fn plan_return_transitions(
    return_type: &VerificationType,
    program: &VerificationProgram,
    option_con: Option<TyConId>,
    result_con: Option<TyConId>,
) -> ReturnTransitionPlan {
    let mut plan = ReturnTransitionPlan::default();
    let mut visited = std::collections::HashSet::new();
    collect_return_transitions(
        return_type,
        program,
        option_con,
        result_con,
        true,
        &mut visited,
        &mut plan,
    );
    plan
}

fn collect_return_transitions(
    ty: &VerificationType,
    program: &VerificationProgram,
    option_con: Option<TyConId>,
    result_con: Option<TyConId>,
    extractable: bool,
    visited: &mut std::collections::HashSet<TyConId>,
    plan: &mut ReturnTransitionPlan,
) {
    match ty {
        VerificationType::Constructed {
            constructor,
            type_arguments,
        } => {
            if program
                .structs
                .get(constructor)
                .is_some_and(|s| !s.transitions.is_empty())
            {
                if extractable {
                    plan.extractions
                        .push(ReturnExtraction::Direct(*constructor));
                } else {
                    plan.unextractable.push(*constructor);
                }
            }
            if extractable && (Some(*constructor) == option_con || Some(*constructor) == result_con)
            {
                match type_arguments.first() {
                    Some(ok_ty) => {
                        let mut inner_plan = ReturnTransitionPlan::default();
                        collect_return_transitions(
                            ok_ty,
                            program,
                            option_con,
                            result_con,
                            true,
                            visited,
                            &mut inner_plan,
                        );
                        for ext in inner_plan.extractions {
                            plan.extractions.push(ReturnExtraction::SuccessPayload {
                                constructor: *constructor,
                                inner: Box::new(ext),
                            });
                        }
                        plan.unextractable.extend(inner_plan.unextractable);
                    }
                    None => {}
                }
                for err_ty in type_arguments.iter().skip(1) {
                    collect_return_transitions(
                        err_ty, program, option_con, result_con, false, visited, plan,
                    );
                }
            } else {
                for arg in type_arguments {
                    collect_return_transitions(
                        arg, program, option_con, result_con, false, visited, plan,
                    );
                }
                // Inspect fields of structs and variant payloads of non-Option/Result
                // enums so nested transition-bearing structs cannot escape unchecked.
                match visited.insert(*constructor) {
                    true => {
                        match program.structs.get(constructor) {
                            Some(st) => {
                                for fty in &st.field_types {
                                    collect_return_transitions(
                                        fty, program, option_con, result_con, false, visited, plan,
                                    );
                                }
                            }
                            None => match program.enum_payload_types.get(constructor) {
                                Some(payloads) => {
                                    for pty in payloads {
                                        collect_return_transitions(
                                            pty, program, option_con, result_con, false, visited,
                                            plan,
                                        );
                                    }
                                }
                                None => {}
                            },
                        }
                        visited.remove(constructor);
                    }
                    false => {}
                }
            }
        }
        VerificationType::Tuple(elements) => {
            for (index, elem) in elements.iter().enumerate() {
                match extractable {
                    true => {
                        let mut inner_plan = ReturnTransitionPlan::default();
                        collect_return_transitions(
                            elem,
                            program,
                            option_con,
                            result_con,
                            true,
                            visited,
                            &mut inner_plan,
                        );
                        for ext in inner_plan.extractions {
                            plan.extractions.push(ReturnExtraction::TupleElement {
                                element_index: index,
                                inner: Box::new(ext),
                            });
                        }
                        plan.unextractable.extend(inner_plan.unextractable);
                    }
                    false => {
                        collect_return_transitions(
                            elem, program, option_con, result_con, false, visited, plan,
                        );
                    }
                }
            }
        }
        VerificationType::Array(elem) => {
            collect_return_transitions(elem, program, option_con, result_con, false, visited, plan);
        }
        VerificationType::Function {
            parameters,
            return_type,
        } => {
            for p in parameters {
                collect_return_transitions(
                    p, program, option_con, result_con, false, visited, plan,
                );
            }
            collect_return_transitions(
                return_type,
                program,
                option_con,
                result_con,
                false,
                visited,
                plan,
            );
        }
        VerificationType::Context { type_arguments, .. } => {
            for arg in type_arguments {
                collect_return_transitions(
                    arg, program, option_con, result_con, false, visited, plan,
                );
            }
        }
        VerificationType::Primitive(_)
        | VerificationType::Parameter(_)
        | VerificationType::Unit
        | VerificationType::SelfType
        | VerificationType::Unknown => {}
    }
}

/// Returns `true` iff `ty` transitively mentions `target` (through type
/// arguments, tuples, arrays, struct fields, or enum variant payloads).
pub fn type_contains_tycon(
    ty: &VerificationType,
    target: TyConId,
    program: &VerificationProgram,
) -> bool {
    let mut visited = std::collections::HashSet::new();
    type_contains_tycon_inner(ty, target, program, &mut visited)
}

fn type_contains_tycon_inner(
    ty: &VerificationType,
    target: TyConId,
    program: &VerificationProgram,
    visited: &mut std::collections::HashSet<TyConId>,
) -> bool {
    match ty {
        VerificationType::Constructed {
            constructor,
            type_arguments,
        } => match *constructor == target {
            true => true,
            false => {
                match type_arguments
                    .iter()
                    .any(|a| type_contains_tycon_inner(a, target, program, visited))
                {
                    true => return true,
                    false => {}
                }
                match visited.insert(*constructor) {
                    false => false,
                    true => {
                        let found = match program.structs.get(constructor) {
                            Some(st) => st
                                .field_types
                                .iter()
                                .any(|f| type_contains_tycon_inner(f, target, program, visited)),
                            None => match program.enum_payload_types.get(constructor) {
                                Some(payloads) => payloads.iter().any(|p| {
                                    type_contains_tycon_inner(p, target, program, visited)
                                }),
                                None => false,
                            },
                        };
                        visited.remove(constructor);
                        found
                    }
                }
            }
        },
        VerificationType::Tuple(elements) => elements
            .iter()
            .any(|e| type_contains_tycon_inner(e, target, program, visited)),
        VerificationType::Array(elem) => type_contains_tycon_inner(elem, target, program, visited),
        VerificationType::Function {
            parameters,
            return_type,
        } => match parameters
            .iter()
            .any(|p| type_contains_tycon_inner(p, target, program, visited))
        {
            true => true,
            false => type_contains_tycon_inner(return_type, target, program, visited),
        },
        VerificationType::Context { type_arguments, .. } => type_arguments
            .iter()
            .any(|a| type_contains_tycon_inner(a, target, program, visited)),
        VerificationType::Primitive(_)
        | VerificationType::Parameter(_)
        | VerificationType::Unit
        | VerificationType::SelfType
        | VerificationType::Unknown => false,
    }
}

/// Apply `extraction` to `return_term`, producing `(target_struct, extracted_term, path_guards)`.
pub fn extract_return_term(
    extraction: &ReturnExtraction,
    return_term: &Term,
    tuple_sym: impl Fn(usize) -> u32 + Copy,
    enum_sym: impl Fn(TyConId, usize, usize) -> u32 + Copy,
    tag_sym: u32,
) -> (TyConId, Term, Vec<Fact>) {
    match extraction {
        ReturnExtraction::Direct(con) => (*con, return_term.clone(), Vec::new()),
        ReturnExtraction::TupleElement {
            element_index,
            inner,
        } => {
            let elem = Term::App(tuple_sym(*element_index), vec![return_term.clone()]);
            extract_return_term(inner, &elem, tuple_sym, enum_sym, tag_sym)
        }
        ReturnExtraction::SuccessPayload { constructor, inner } => {
            let tag = Term::App(tag_sym, vec![return_term.clone()]);
            let payload = Term::App(enum_sym(*constructor, 0, 0), vec![return_term.clone()]);
            let (con, term, mut guards) =
                extract_return_term(inner, &payload, tuple_sym, enum_sym, tag_sym);
            guards.push(Fact::Eq(tag, Term::Const(0)));
            (con, term, guards)
        }
    }
}

#[cfg(test)]
mod tests {
    use buri_diagnostics::diagnostics::Diagnostics;

    use crate::lower::lower_program;
    use crate::verifier::verify_program;

    fn verify_source(source: &str) -> Diagnostics {
        let checked = crate::lower::tests::check_source_for_tests(source);
        let program = lower_program(&checked);
        let mut diags = Diagnostics::new();
        let _ = verify_program(&program, &checked, None, &mut diags);
        diags
    }

    #[test]
    fn monotone_transition_passes_and_decrement_fails() {
        let ok = verify_source(
            "struct Counter {
                n: Int,
                invariant (self.n >= 0 && self.n < 1000),
                transition (self.n >= old(self.n)),
            }
            fn step(c: Counter): Counter
                requires (c.n < 999)
            {
                Counter { n: c.n + 1 }
            }",
        );
        assert!(!ok.has_errors(), "unexpected errors: {:?}", ok.items);

        let bad = verify_source(
            "struct Counter {
                n: Int,
                invariant (self.n >= 0),
                transition (self.n >= old(self.n)),
            }
            fn regress(c: Counter): Counter
                requires (c.n > 0)
            {
                Counter { n: c.n - 1 }
            }",
        );
        assert!(bad.has_errors(), "expected transition violation to fail");
    }

    #[test]
    fn unextractable_list_return_of_transition_struct_fails_closed() {
        let bad = verify_source(
            "struct Counter {
                n: Int,
                transition (self.n >= old(self.n)),
            }
            fn smuggle(c: Counter): [Counter] {
                [Counter { n: 0 }]
            }",
        );
        assert!(
            bad.has_errors(),
            "returning transition-bearing struct inside [T] must fail closed"
        );
    }
}
