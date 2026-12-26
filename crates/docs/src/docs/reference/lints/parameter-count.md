---
title: A function takes few parameters
severity: warning
message: "`{name}` takes {count} parameters"
note: "`self` and `ctx` are not counted, so {limit} is the limit on the data a caller has to assemble"
fix: group the parameters that always travel together into a struct, and take that instead
adapted-from: habit-hooks (https://github.com/habit-hooks/habit-hooks) guides/too-many-parameters.md, © 2026 Ivett Ördög, used under the MIT license
---
- Look for an existing type that already owns a group of these parameters.
- Create a new struct for values that travel together, and move related methods onto it.
- Avoid generic bags like `FooProps` that just wrap every argument under a new name.
