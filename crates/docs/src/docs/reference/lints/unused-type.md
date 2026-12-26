---
title: Every declared type is used
severity: warning
message: "nothing uses `{name}`"
note: a type nothing names, builds or matches is a shape the program does not have
fix: delete it, or use it — a type meant to be published belongs on the library's surface
---
This rule skips types re-exported by `lib.buri` or `testing/lib.buri`.

A type's own `impl` and `derive` blocks do not count as uses.
