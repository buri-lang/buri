---
title: Every variant is constructed or matched
severity: warning
message: "nothing constructs or matches `{type}.{name}`"
note: a variant nothing builds is a case the value can never be in, and every `match` on the enum still carries an arm for it
fix: delete the variant, or construct it
---
- Naming a variant in a pattern keeps it alive.
- Wildcard `_` arms and `derive` blocks do not.
- This rule skips enums exposed by `lib.buri` or `testing/lib.buri`, including those in surfaced signatures or exported fields.
