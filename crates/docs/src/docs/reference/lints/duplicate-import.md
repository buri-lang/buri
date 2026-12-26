---
title: A module is imported once
severity: warning
message: "`{module}` is imported twice"
note: two statements for one module drift apart, and the top of the file stops being the whole account of what it borrows
fix: merge the two into one import
adapted-from: habit-hooks (https://github.com/habit-hooks/habit-hooks) guides/duplicate-import.md, © 2026 Ivett Ördög, used under the MIT license
---
Use the language's type-import syntax when separating type imports from value imports.
