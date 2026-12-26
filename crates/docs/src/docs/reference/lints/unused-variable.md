---
title: Every `let` binding is read
severity: warning
message: "`{name}` is bound and never used"
note: a binding nothing reads is either a computation whose result is dead or a value that was meant to be wired in and was not
fix: use it, or delete the `let`
adapted-from: habit-hooks (https://github.com/habit-hooks/habit-hooks) guides/unused-variable.md, © 2026 Ivett Ördög, used under the MIT license
---
Delete the computation along with the binding if nothing needs its result. If the right-hand side does needed work, check, pass, or return its value.
