---
title: A function is one responsibility
severity: warning
message: "`{name}` is {lines} lines long"
note: a body past {limit} lines is almost always carrying more than one responsibility, and the length is the symptom rather than the fault
fix: find the responsibility boundaries in the body and give each one a function of its own
adapted-from: habit-hooks (https://github.com/habit-hooks/habit-hooks) guides/oversized-function.md, © 2026 Ivett Ördög, used under the MIT license
---
Array literal elements and `match` arms count as one line.

Split the body along real responsibility boundaries instead of extracting arbitrary `helperA` and `helperB` functions.
