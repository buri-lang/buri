---
title: Every source file belongs to a rule
message: "{file} belongs to no library or binary, so nothing builds it"
fix: add it to the library's or the binary's `{field}`, or delete it — {how}
adapted-from: habit-hooks (https://github.com/habit-hooks/habit-hooks) guides/unused-file.md, © 2026 Ivett Ördög, used under the MIT license
reproduction: none
---
Delete the file if it is orphaned, or add it to the rule that should build it instead of ignoring the path.
