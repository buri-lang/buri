---
title: Branches nest shallowly
severity: warning
message: this branch is nested {depth} levels deep
note: the limit is {limit}; an `else if` chain counts as one level, and a lambda body starts again at zero
fix: pull the inner branch into a named function, or replace the ladder with one `match`
adapted-from: habit-hooks (https://github.com/habit-hooks/habit-hooks) guides/deep-nesting.md, © 2026 Ivett Ördög, used under the MIT license
---
Ways to flatten nested branches:

- Propagate `.Err` or `.None` with `?`.
- Replace an `if`/`else` ladder with one `match`.
- Extract a coherent inner block into a named helper function.

Avoid merging unrelated conditions with `&&` just to reduce depth.
