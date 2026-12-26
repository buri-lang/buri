---
name: buri-language
description: Use when reading or writing Buri (.buri) source code, syntax, expressions, patterns, modules, contracts, and rules that trip up developers arriving from Rust, TypeScript, or Go.
---

# Buri: the language

Buri is strict, purely functional, and statically typed, with TypeScript-shaped syntax, Rust-shaped data declarations, and Roc-shaped platforms and effects. Run `buri docs` for all language topics and stdlib modules, or `buri docs search <words>` to search by intent before hand-rolling helpers.

## Twelve rules that trip people up

- **No mutation.** Every binding is immutable. Buri has no assignment, `mut`, references, or borrow checker.
- **No loops.** Use recursion or folds. The compiler eliminates tail calls, including mutual tail calls.
- **No `return`.** Postfix `?` is the only early exit.
- **No `null` or `undefined`.** Use `Option<T>`. Array indexing returns `Option<T>`.
- **Mandatory `else` and parenthesised conditions.** Write `if (n < 0) { ... } else { ... }`. Conditions must be `Bool`.
- **No implicit numeric conversion.** `1.0 + 1` and `I32 + I64` fail. Convert explicitly with methods like `a.toI64()`.
- **Effects pass through `ctx`.** A function without `ctx` or an effect-carrying `self` is pure. Call effect modules with `ctx` (`io.println(ctx, "hi")`), never as methods on `ctx` (`effect-method-call`). See `buri-types`.
- **Bare pattern identifiers bind variables.** `None` binds a variable; write `.None` or `Option.None` to match the variant.
- **Must-use `Result`.** Discarding a `Result` (`let _ = f()` or a bare call) fails with `result-discarded`. Handle it with `?`, `match`, or `.withDefault(...)`, or drop it explicitly with `.ignore()` (`buri lint` flags `ignored-result`). Printing returns a `Result`: `let _ = io.println(ctx, "hi").ignore();`.
- **No relative imports.** Paths start with `core/`, `ui/`, `std/`, or `//`.
- **Methods belong to the defining module.** Put `impl` blocks in the module that declares the type.
- **No `panic` or `unreachable`.** Handle every case. Division by zero and stack overflow abort uncatchably.

## A whole program

```buri
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout };

enum Shape {
    Circle(Float),
    Rect { width: Float, height: Float },
    Empty,
}

impl Shape {
    fn area(self): Float {
        match (self) {
            .Circle(r) => 3.14159 * r * r,
            .Rect { width, height } => width * height,
            .Empty => 0.0,
        }
    }
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
    };

    let shapes = [Shape.Circle(1.0), Shape.Rect { width: 2.0, height: 3.0 }];
    let total = shapes.map(ctx, fn(s) => s.area()).sumFloat();
    let _ = io.println(ctx, "total area: ${total}").ignore();
    .Ok(())
}
```

`main` takes its platform host (`NativeHost`, `NodeHost`, or `WebHost`) and returns `Result<(), Str>`. `.Ok(())` exits `0`; `.Err(msg)` prints `msg` to stderr and exits `1`. Always import effect names used in `context { ... }` (`unknown-effect` otherwise). See `buri docs guides/custom-platforms` for repository platforms and multi-platform entries.

## Modules

```buri repo=cli/tests/example
from "core/list" import * as list;
from "core/list" import { filter, map };
from "core/list" import { map as listMap };
from "//lib/money" import { Cents };
```

- Wildcard imports require a namespace (`* as <name>`).
- Declarations and struct fields default to private; prefix with `export` to expose them. Enum variants inherit the enum's visibility.
- Re-export explicitly: `from "//lib/money/cents.buri" export { Cents, add };` (no `export *`). Never export `impl` or `derive`.
- Declaration order is unrestricted and mutual recursion needs no forward declarations.
- Outside a package, import its surface (`"//lib/money"`, `"//lib/money/testing"`). Inside a package, import a file (`"//lib/money/cents.buri"`).

## Declarations

```buri
from "core/secret" import { Secret };

type UserId = Str; // transparent alias

derive Equal, Ordered, Show for Meters;
struct Meters(export F64); // tuple struct; `;`-terminated

struct User {
    export id: UserId,
    secret: Secret<Str>, // formats as `***`
}

enum Tree<T> {
    Leaf,
    Node(Tree<T>, T, Tree<T>),
}

impl Meters {
    export fn doubled(self): Meters {
        Meters(self.0 * 2.0)
    }
}
```

- Top-level `fn` declarations require explicit parameter and return types. Lambdas and `let` bindings infer types.
- Buri has no overloading, default arguments, or variadics.
- Every `impl` method takes `self` first. Struct update uses `User { ..u, secret: secret.of("new") }`, and field shorthand uses `User { id }`.
- `derive Flags` (`core/flags`) packs a `Bool` struct into one word. `derive Index` on `struct Slot(U32);` enables `IndexSet<Slot>` (`core/indexset`).

## Expressions

`if`, `match`, and blocks are expressions. `let` is the only statement, except in test sources where `()`-typed expressions can end with `;`.

```buri wrap=body use=skills
let hypotenuse = {
    let a2 = a * a;
    let b2 = b * b;
    math.squareRoot(a2 + b2)
};

let label = if (n < 0) {
    "negative"
} else if (n == 0) {
    "zero"
} else {
    "positive"
};

let describe = match (shape) {
    .Circle(r) if r > 100.0 => "huge circle",
    .Circle(_) => "circle",
    .Rect { width: w, height: h } => if (w == h) { "square" } else { "rect" },
    .Empty => "nothing",
};

let inc = fn(x) => x + 1;
let sum = xs.fold(fn(acc, x) => acc + x, 0);
```

```buri use=skills
fn loadPort<C: Allocator + FileSystemRead>(ctx: C, at: Path): Result<Int, IoError> {
    let text = fs.readText(ctx, at)?;
    .Ok(text.trim().toInt().withDefault(8080))
}
```

- Parenthesise `match` scrutinees and terminate every arm with a comma. Guards do not count toward exhaustiveness.
- Comparisons are non-associative (`a < b < c` fails). Bitwise operators bind tighter than comparisons. Use `bits.shiftLeft` and `bits.shiftRight` instead of `<<`/`>>`.
- Parenthesise lambdas inside binary expressions (`2 * (fn(x) => x)`). Shadowing is allowed in the same block.
- `?` requires a matching `Result<_, E>` return type; convert errors explicitly with `result.mapErr`. `withDefault` evaluates its fallback eagerly; use `match` for lazy fallbacks.

## Patterns

| Form | Example |
|---|---|
| Wildcard / binding | `_`, `n` |
| Named subpattern | `whole @ .Circle(r)` |
| Literal | `0`, `-1`, `"yes"`, `'x'`, `true` |
| Qualified / inferred variant | `Option.Some(x)`, `.Empty` |
| Struct | `User { id, name: n }`, `User { id, .. }` |
| Tuple struct / tuple / array | `Meters(m)`, `(a, b)`, `[first, ..rest]` |
| Or | `.Circle(_) \| .Empty` |

Struct patterns without `..` must name every field. Array rest binds at the end only. Or-alternatives must bind identical names and types. `let` patterns must be irrefutable.

## Evaluation, strings, and numbers

- Evaluation is strict, top-to-bottom for `let` bindings and left-to-right for arguments and binary operands (except short-circuiting `&&` and `||`). Lambdas capture by value; see `buri-types` for effect capture rules.
- `"a ${b} c"` produces a zero-allocation `Template`. Convert to `Str` with `str.format(ctx, "...")`. `Str` widens implicitly to `Template` in argument position.
- Unconstrained integer literals default to `Int` (`I64`), and floats default to `Float` (`F64`).
- Integer `/` truncates toward zero and `%` takes the dividend's sign. Division by zero and integer overflow abort; use `checkedAdd`, `wrappingAdd`, `saturatingAdd`, or `core/bits` when overflow is expected.
- Float `==` treats `NaN == NaN` as true; `<` follows IEEE-754. `compare` defines a total order (`-0.0 == 0.0`, `NaN` last).

## Contracts and invariants

Functions accept `requires (cond)`, `ensures (cond)` (using `return`), and paired `recurses (expr increases|decreases)` + `terminates (cond)`. Structs accept `invariant (cond)` inside `{ ... }` using `self`. Contracts are pure and support `forall`. `list.at(i)` requires in-bounds indices and elides checks in `--release`. Run `buri verify //...` or `buri docs guides/verification`.

## Conventions and diagnostics

Use `UpperCamelCase` for types and variants, `lowerCamelCase` for functions and bindings, `SCREAMING_SNAKE_CASE` for constants, and `lowercase` for modules. Prefix doc comments with `///` above declarations and `//!` at the top of a file. Every diagnostic ends with `[code]`; run `buri docs error <code>` or `buri docs lint <code>`.
