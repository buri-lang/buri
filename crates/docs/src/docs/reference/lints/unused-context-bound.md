---
title: A context asks for the effects it uses
severity: warning
message: 'bound `{bound}` on `{param}` is not used by this function'
note: "a bound on a context parameter is a demand made of every caller — it says the function needs that capability, and one the body never exercises makes callers hold a capability for nothing"
fix: remove the bound
---
A body uses a bound when it:

- passes `ctx` to a callee that requires that bound
- builds a type whose `impl` requires that bound on `C`
- passes `ctx` to a function-typed parameter, which counts as using every bound

This rule skips:

- methods in an `impl` block, whose bounds must match the trait
- declarations without a body, such as trait methods, effect operations, and intrinsics
- type parameters that are not on `ctx` or have no effect bounds
- bodies that failed to type-check

`buri lint --fix` removes unused bounds without changing call sites, even on published functions.
