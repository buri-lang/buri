---
title: A function that takes `ctx` uses it
severity: warning
message: '`ctx` is not used; the function is pure'
note: "a `ctx` parameter is the whole of what a function may do to the world, so one the body never reads makes every caller hold a context for a computation that touches nothing"
fix: remove the `ctx` parameter, and the context argument at every call site
---
This rule checks whether anything in the function body names `ctx`. It skips:

- methods in an `impl` block
- declarations without a body, such as trait methods, effect operations, and intrinsics
- lambdas

`buri lint --fix` removes the parameter and call-site arguments unless:

- `lib.buri` re-exports the function
- code passes the function as a value
- the package failed to type-check
