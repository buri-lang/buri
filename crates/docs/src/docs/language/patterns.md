## 7. Patterns

### 7.1 Forms

| Form | Example |
|---|---|
| Wildcard | `_` |
| Binding | `n` |
| Named subpattern | `whole @ .Circle(r)` |
| Literal | `0`, `-1`, `"yes"`, `'x'`, `true` |
| Qualified variant | `Option.Some(x)`, `Shape.Empty` |
| Inferred variant | `.Some(x)`, `.Empty` |
| Struct | `User { id, name: n }`, `User { id, .. }` |
| Tuple struct | `Meters(m)` |
| Tuple | `(a, b)` |
| Array | `[]`, `[x]`, `[first, ..rest]` |
| Or | `.Circle(_) | .Empty` |

`User { id, name }` binds `id` and `name`. Struct patterns must list every field unless they end with `..`. Array rest patterns (`..rest`) must appear last. Every branch of an or-pattern must bind the same names with the same types.

### 7.2 Why variants must be qualified

A bare identifier in a pattern always binds a variable (`None` binds `None`). Match variants with `.None` or `Option.None` so parsing stays independent of name resolution.

### 7.3 Exhaustiveness

Every `match` must cover all values of its scrutinee. The checker tracks enum variants, `Bool`, tuples, structs, and array lengths; integer and string matches require a `_` arm.

Or-patterns contribute to coverage at any nesting depth (`.Some(true | false)` covers `.Some`). Guarded arms contribute no coverage because guards can fail. Unreachable arms and unreachable or-pattern alternatives (checked against earlier arms and left-hand alternatives, including nested ones) are compile errors.

---
