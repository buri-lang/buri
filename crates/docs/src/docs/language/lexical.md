## 3. Source text and lexical structure

### 3.1 Encoding

Source files use UTF-8. Identifiers use ASCII in v0.3. String and character literals accept any Unicode scalar value.

### 3.2 Whitespace and comments

Whitespace separates tokens only. Buri has no significant newlines, automatic semicolons, or indentation rules.

```buri
// line comment
/* block comment /* which nests */ still a comment */
/// doc comment; attaches to the declaration that follows
fn answer(): Int {
    42
}
```

`//!` documents the module and must appear before its first item. Placing it anywhere else produces `module-doc-not-first`.

`buri docs <module>`, `buri docs search`, and the language server publish `//!` comments and `///` comments on exported declarations. `//` and `////` are ordinary comments.

### 3.3 Identifiers and naming

`IDENT` matches `[A-Za-z_][A-Za-z0-9_]*`, excluding keywords and reserved words.

The grammar does not enforce these naming conventions:

| Kind | Convention | Example |
|---|---|---|
| Types, structs, enums, variants | `UpperCamelCase` | `UserId`, `Some` |
| Functions, parameters, bindings | `lowerCamelCase` | `readConfig`, `ctx` |
| Constants | `SCREAMING_SNAKE_CASE` | `MAX_RETRIES` |
| Modules | `lowercase` | `list`, `str` |

### 3.4 Keywords

`as` `const` `context` `ctx` `derive` `effect` `else` `ensures` `enum` `export` `false` `fn` `for` `forall` `from` `if` `impl` `import` `invariant` `let` `match` `recurses` `requires` `return` `self` `Self` `struct` `terminates` `test` `trait` `true` `type`

- `for` appears only in `impl ... for ...` and `derive ... for ...`.
- `self` appears only as the first parameter of a method in an `impl` block. `Self` appears only inside a `trait` or `impl`.
- `test` declarations appear only in test sources (Section 11.2). `context` expressions appear only where Section 11.3 allows them.
- `ctx` is legal as the parameter after `self` (Section 10.2), or as a `let` binding in an entry body, test source, or test-only module.
- `const` has no grammar production and triggers `const-declaration`, suggesting `let`.
- `assert` is the `core/testing/assert` module rather than a keyword (Section 11.2.1).

Reserved words rejected in v0.3: `async` `await` `break` `continue` `do` `in` `is` `loop` `module` `mut` `opaque` `panic` `pub` `unreachable` `use` `when` `where` `while` `with` `yield`.

### 3.5 Literals

```buri wrap=body
let n = 3;
let ints = [42, 1_000_000, 0xFF, 0o755, 0b1010_0110];
let floats = [3.14, 1.0e-9, 6.02e23];
let strs = ["hello", "tab\there"];
let chars = ['a', '\n'];
let bools = [true, false];
let template = "n = ${n}";
```

- Float literals must start with a digit (write `0.5` instead of `.5`).
- Underscores may separate digits anywhere after the first digit.
- Leading zeros are valid, and `buri format` removes them (`007` becomes `7`). Prefixed literals like `0x0F` keep their digits.
- Numeric literals have no type suffixes. Inference determines their type from context, defaulting to `Int` or `Float` (Section 5.1.1).

Escapes:

```buri wrap=body
let named = ["\n", "\r", "\t", "\0", "\\", "\""];
let inCharacters = ['\n', '\r', '\t', '\0', '\\', '\''];
let byCodePoint = ("\u{1b}", '\u{7f}'); // any scalar value
```

`buri format` escapes C0 control characters and `DEL` (by name or `\u{...}`), and writes all other scalars directly (`"\u{41}"` becomes `"A"`).

### 3.6 String interpolation and `Template`

A string literal containing `${ ... }` has type `Template`. Constructing a `Template` does not allocate, so `io.println(ctx, "hi ${name}")` requires only `Stdout`. Converting a `Template` to a `Str` requires an `Allocator`:

```buri
# from "core/str" import * as str;
# from "platform/effect" import { Allocator };
#
fn greet<C: Allocator>(ctx: C, name: Str): Str {
    str.format(ctx, "Hello, ${name}!")
}
```

Interpolation holes accept `Int`, `Float`, `Bool`, `Char`, `Str`, types with `derive Show`, and nested arrays or tuples of those types. Derived `Show` holes render without an `Allocator`.

Hand-written `impl Show` types and generic `T: Show` values cannot appear directly in a hole because `Template` carries no `Allocator` context. Call `show(ctx)` explicitly:

```buri
# from "core/str" import * as str;
# from "platform/effect" import { Allocator };
#
# enum Suit {
#     Hearts,
#     Spades,
# }
#
# impl Show for Suit {
#     fn show<C: Allocator>(self, ctx: C): Str {
#         match (self) {
#             .Hearts => "hearts",
#             .Spades => "spades",
#         }
#     }
# }
#
fn describe<C: Allocator>(ctx: C, suit: Suit): Str {
    str.format(ctx, "the suit is ${suit.show(ctx)}")
}
```

`Str` implicitly widens to `Template` in argument positions and alongside `Template` values in `if`, `match`, or array literals (for example, `match (n) { 0 => "none", _ => "${n} items" }`). This is the only implicit conversion in Buri.

Write `\$` for a literal dollar sign before `{`.

---
