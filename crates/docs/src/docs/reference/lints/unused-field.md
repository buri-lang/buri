---
title: Every field is read
severity: warning
message: "nothing reads `{type}.{name}`"
note: filling a field in is not reading it, so a field every literal supplies and nothing ever consults is storage the program carries and never opens
fix: delete the field, or read it
---
This rule skips:

- exported fields on types re-exported by `lib.buri` or `testing/lib.buri`
- types with a derived `Equal`, `Ordered`, `Hash`, or `Show`
- types passed to the runtime or compared structurally
