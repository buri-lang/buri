---
title: A derived operator needs a struct
message: '`{type}` derives `{operator}` only for a struct'
note: a derived operator applies the operation field by field, and an enum has no fields of its own
fix: write the `impl` by hand
reproduction: none
---
