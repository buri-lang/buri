# A bound on a type nothing determines

`sized(.None)` with `fn sized<T: Size>(x: Option<T>)` used to fail inside `sized` with "`Size` cannot be derived". Now the call itself is refused with `undetermined-bounded-type`.

## Landed

- `Infer::discharge_obligations` returns each obligation that passed only because its type still holds a variable.
- `Infer::check_undetermined_bounds` runs after `default_unconstrained` and asks each one again, with every variable now `()`. A failure is reported at the obligation's span: the call, method call, operator or context binding.
- The check is skipped once the body already has an error, so `sized(missing)` reports only `unknown-name`.
- A bound `()` satisfies (`Equal`, `Ordered`, `Show`, `Hash`, `ToJson`, `FromJson`) still compiles.
- The `unused-context` fix deletes the context's type parameter with the parameter, so it never leaves `fn f<C: Allocator>(x: Int)`. Where the body, another parameter, the answer's type or a call's type arguments name it, the finding stands with no fix.
- Docs: `crates/docs/src/docs/reference/errors/undetermined-bounded-type.md` and a paragraph in SPEC 5.10.

## Tests

- Reject cases in `cli/tests/reject/`:
  - `undetermined_type_with_a_bound`
  - `undetermined_type_with_a_method_bound`
  - `undetermined_type_with_a_trait_method_bound`
  - `undetermined_type_with_an_effect_bound`
  - `undetermined_type_inside_a_conditional_impl`
  - `undetermined_type_inside_a_conditional_impl_method`
  - `undetermined_type_inside_a_conditional_impl_operator`
  - `undetermined_type_inside_a_context_binding`
  - `undetermined_type_with_a_bound_after_a_mistake`
- `cli/tests/conformance/lib/semantics/test/generics.buri`: "a type nothing determines is (), which satisfies an Equal bound".
- `cli/tests/repositories/linting/a_context_type_parameter`: the lint fix and the type parameter.

## Next

Code outside this repo may declare a bounded type parameter nothing determines, such as `fn f<C: Allocator>(x: Int)`. Calls to it are now refused. That code was not checked.
