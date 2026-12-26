---
title: A schema is one this toolchain can read
message: '{problem}'
fix: '{remedy}'
reproduction: none
---
# A schema is one this toolchain can read

```text
error: `minimum` is a number [json-invalid-schema]
 --> lib/deploy/regions.schema.json:5:20
```

Buri also rejects two valid JSON Schema 2020-12 constructs:

- Draft-07 keywords that 2020-12 silently ignores, such as `dependencies` and `additionalItems`.
- `pattern` regexes using lookbehind, back-references, or `\p{...}` (see `buri docs guides/json`).
