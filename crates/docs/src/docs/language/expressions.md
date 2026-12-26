## 6. Expressions

`if`, `match`, and blocks are expressions; `let` is a binding statement.

### 6.1 Precedence

Lowest to highest:

| Level | Operators | Associativity |
|---|---|---|
| 0 | `fn(...) => e` | top-level only (never a sub-operand) |
| 1 | `\|\|` | left |
| 2 | `&&` | left |
| 3 | `==` `!=` `<` `<=` `>` `>=` | **non-associative** |
| 4 | `\|` | left |
| 5 | `^` | left |
| 6 | `&` | left |
| 7 | `+` `-` | left |
| 8 | `*` `/` `%` | left |
| 9 | `-` `!` `~` (prefix) | right |
| 10 | `.f` `.0` `(args)` `[i]` `?` `<T>` `{ ... }` | left |

Chained comparisons like `a < b < c` are parse errors. Bitwise operators bind tighter than comparisons (`a & MASK == 0` parses as `(a & MASK) == 0`). Buri has no `<<` or `>>` operators; call `bits.shiftLeft(x, n)` and `bits.shiftRight(x, n)`.

### 6.2 Arithmetic

`+`, `-`, `*`, `/`, and `%` desugar to the operator traits in Section 5.12.4. Built-in numeric operators require identical operand types with no implicit promotion (`1.0 + 1` is an error).

Integer `/` truncates toward zero and `%` keeps the dividend's sign (`a == (a / b) * b + (a % b)`). Integer division by zero aborts at runtime, and a literal zero divisor is a compile error. Float division by zero follows IEEE-754 (`+inf`, `-inf`, `NaN`).

Integer overflow aborts with `integer overflow` on all backends across `+`, `-`, `*`, negation, `abs`, and `MIN / -1`:

```buri
fn next(x: I8): I8 {
    x + 1 // aborts when x is 127
}
```

Use `Checked`, `Wrapping`, or `Saturating` (Section 6.2.2) for defined overflow behavior.

Float `==` is an equivalence relation (`-0.0 == 0.0`, `NaN == NaN`), while `<`, `<=`, `>`, and `>=` follow IEEE-754 and return `false` for `NaN` operands (even behind an `Ordered` bound). Use `math.isNan(x)` to test for `NaN`, or `compare` for a total order (Section 5.11). `bytes.f64FromBytes` canonicalizes all `NaN` bit patterns to one quiet `NaN`.

Floats format as the shortest round-tripping decimal across all backends:

- `NaN`, `inf`, and `-inf` print literally.
- Whole numbers with magnitude below `1e21` print with `.0` (`1.0`, `-0.0`).
- Values with magnitude in `[0.000001, 1e21)` print as plain decimals (`0.000001`, `-1.5`).
- All other values use scientific notation (`1e+21`, `1e-7`, `5e-324`).

#### 6.2.1 Conversions

Numeric conversions are explicit methods in `core/number`. Buri has no `as` cast (`as` appears only in imports):

```buri
# from "core/number" import { RangeError };
#
# fn demo(big: I64, hits: Int, total: Int): F64 {
    let a: I32 = 7;
    let b = a.toI64(); // I64, always exact
    let c: Result<I32, RangeError> = big.toI32(); // may not fit
    let d = big.wrapToU8(); // modular, for checksums and wire formats
    let ratio = hits.toF64() / total.toF64();
#     ratio
# }
```

| Shape | Returns | When it does not fit |
|---|---|---|
| `x.toT()` where every `T` value fits | `T` | cannot happen |
| `x.toT()` where it might not | `Result<T, RangeError>` | `.Err` |
| `x.wrapToT()` | `T` | keeps the low bits (integer `T`) or rounds (float `T`) |

- `toF64` on integers never fails; it is exact up to 2^53 and rounds identically on all backends.
- `Char` follows the same convention: `c.toU32()` is exact and `n.toChar()` returns `Result<Char, RangeError>`.
- Float-to-integer `toT()` succeeds only for whole, in-range values (`2.5`, `NaN`, and infinities return `.Err`). `wrapToT()` truncates toward zero and keeps the low bits (`NaN` and infinities become `0`).

#### 6.2.2 Checked and wrapping arithmetic

For defined overflow, call these trait methods:

```buri
trait Checked {
    fn checkedAdd(self, rhs: Self): Option<Self>;
    fn checkedSubtract(self, rhs: Self): Option<Self>;
    fn checkedMultiply(self, rhs: Self): Option<Self>;
    fn checkedDivide(self, rhs: Self): Option<Self>;
}

trait Wrapping {
    fn wrappingAdd(self, rhs: Self): Self;
    fn wrappingSubtract(self, rhs: Self): Self;
    fn wrappingMultiply(self, rhs: Self): Self;
}

trait Saturating {
    fn saturatingAdd(self, rhs: Self): Self;
    fn saturatingSubtract(self, rhs: Self): Self;
    fn saturatingMultiply(self, rhs: Self): Self;
}

trait Bounded {
    fn minValue(): Self;
    fn maxValue(): Self;
}
```

```buri
# from "core/number" import * as number;
#
# fn demo(a: Int, b: Int, seed: U32, byte: U32): U8 {
    let safe = a.checkedAdd(b).withDefault(0);
    let hash = seed.wrappingMultiply(31).wrappingAdd(byte);
    let ceiling = number.maxValue<U8>();
#     ceiling
# }
```

All built-in integer types implement all four traits; floats implement `Bounded` only. `Checked` returns `.None` on overflow, and `Bounded` and `Saturating` use the type's exact bounds on every backend.

### 6.3 Blocks

A block contains zero or more `let` bindings followed by a result expression. The [grammar](../grammar.ebnf) allows omitting the result expression, but the typechecker requires one everywhere except `test` bodies:

```buri
# from "core/math" import * as math;
#
# fn demo(a: Float, b: Float): Float {
    let hypotenuse = {
        let a2 = a * a;
        let b2 = b * b;
        math.squareRoot(a2 + b2)
    };
#     hypotenuse
# }
```

Bindings evaluate in order (Section 8.2) and allow shadowing within the same block. `let` patterns must be irrefutable:

```buri wrap=body
# let raw = "  Ada ";
let name = raw.trim();
let name = name.toLower(ctx); // legal; the earlier `name` is inaccessible
```

### 6.4 `if`

```buri wrap=body
# let n = 3;
let label = if (n < 0) {
    "negative"
} else if (n == 0) {
    "zero"
} else {
    "positive"
};
```

Conditions must be parenthesized `Bool` expressions (no truthiness). Both branches must be blocks of the same type, and `else` is required.

### 6.5 `match`

```buri
# enum Shape {
#     Empty,
#     Circle(Float),
#     Rect { width: Float, height: Float },
# }
#
# fn demo(shape: Shape): Str {
    let describe = match (shape) {
        .Circle(r) if r > 100.0 => "huge circle",
        .Circle(_) => "circle",
        .Rect { width: w, height: h } => if (w == h) { "square" } else { "rect" },
        .Empty => "nothing",
    };
#     describe
# }
```

- Parenthesize the scrutinee.
- Separate arms with commas, even after block bodies; trailing commas are optional.
- The first matching arm executes.
- Guards (`if expr`) do not contribute to exhaustiveness.
- Every `match` must be exhaustive (Section 7.3).

### 6.6 Calls and lambdas

```buri
fn add(a: Int, b: Int): Int {
    a + b
}

# fn demo(xs: [Int]): Int {
    let inc = fn(x) => x + 1;
    let addTyped = fn(a: Int, b: Int): Int => a + b;
    let sum = xs.fold(fn(acc, x) => acc + x, 0);
#     sum
# }
```

Lambdas start with `fn` and omit parameter or return types when inference can determine them. A lambda body extends as far right as possible, so parenthesize lambdas inside binary expressions (`2 * (fn(x) => x)`). Buri has no partial application.

### 6.7 Method calls

```buri
# from "core/math" import * as math;
#
# struct Square(Int);
#
# impl Square {
#     fn area(self): Int {
#         self.0 * self.0
#     }
# }
#
# struct User {
#     name: Str,
# }
#
# fn demo(user: User, pair: (Int, Str), xs: [Int], i: Int, sq: Square): Int {
    let name = user.name; // struct field
    let first = pair.0; // tuple element
    let item = xs[i]; // Option<T>
    let root = math.squareRoot; // module member
    let area = sq.area(); // method call
#     area
# }
```

Field access, tuple indexing, module qualification, and method calls share one dotted syntax resolved by name resolution.

#### 6.7.1 Declaring a method

Declare inherent methods inside an `impl` block in the type's defining module, with an untyped `self` first parameter:

```buri
export struct Square {
    height: Int,
    width: Int,
}

impl Square {
    export fn area(self): Int {
        self.height * self.width
    }

    export fn scaled(self, factor: Int): Square {
        Square { height: self.height * factor, width: self.width * factor }
    }
}

// NOT a method
export fn combine(a: Square, b: Square): Square {
    Square { height: a.height + b.height, width: a.width + b.width }
}
```

Typing `self` produces `typed-self`. A top-level `fn` cannot take `self`, and an `impl` function must take `self`. `impl` and `derive` blocks are never exported; inherent methods carry their own `export` modifier. Use `impl Trait for Type` for trait conformance (Section 5.12.2).

Type parameters mentioned in the `self` type belong to `impl`; additional ones belong to the method:

```buri
export struct Pair<T>(T, T);

impl<T> Pair<T> {
    export fn map<U>(self, f: fn(T) => U): Pair<U> {
        Pair(f(self.0), f(self.1))
    }
}
```

#### 6.7.2 Calling a method

`x.f(a, b)` passes `x` as `self`, followed by `ctx` if present, then the remaining arguments (Section 10.7):

```buri wrap=body
# let xs = [1, 2, 3];
# let double = fn(x: Int): Int => x * 2;
let doubled = xs.map(ctx, double); // reads as: this list, in this world, mapped
```

Methods resolve through the receiver's type and need no import:

```buri repo=cli/tests/example package=//lib/ledger
from "//lib/money" import { Cents }; // the type, not `add` or `isZero`

fn cancels(a: Cents, b: Cents): Bool {
    a.add(b).isZero() // both resolve with no further imports
}
```

#### 6.7.3 Resolution

`x.f(...)` resolves in three steps:

1. If `x` has a field `f`, it accesses that field. Call a function-typed field as `(x.f)(...)`.
2. If `x` has a concrete type, `f` resolves to an inherent or trait method in that type's defining module. Only inherent methods check `export`.
3. If `x` has a type parameter, `f` must come from one of its trait bounds (Section 5.10).

| Type | Defining module |
|---|---|
| a `struct` or `enum` you declared | the module declaring it |
| `[T]` | `core/list` |
| `Str` | `core/str` |
| `Char` | `core/character` |
| `Bool` | `core/bool` |
| every integer and float type | `core/number` |
| `Option<T>` | `core/option` |
| `Result<T, E>` | `core/result` |
| tuples, function types, `Template` | none (no methods) |

Type aliases are transparent, so `Int` and `I64` share all methods. Effect methods cannot be called directly outside the standard library or an effect `impl`; pass `ctx` to a module function instead (Section 10.2).

If two bounds declare the same method name, qualify the call through the trait (`Ordered.compare(x, y)`). Methods cannot be added outside a type's defining module and cannot be passed as function values without a lambda.

### 6.8 `?` — error propagation

Postfix `?` unwraps a `Result` or `Option`, returning the failure from the enclosing function:

```buri
# from "core/fs" import * as fs;
# from "core/fs" import { FileSystemRead, Path };
# from "platform/effect" import { Allocator, IoError };
#
# enum ConfigError {
#     Unreadable(IoError),
#     Malformed,
# }
#
# struct Config {
#     port: Int,
# }
#
# fn parseConfig(text: Str): Result<Config, ConfigError> {
#     match (text.toInt()) {
#         .Some(port) => .Ok(Config { port }),
#         .None => .Err(.Malformed),
#     }
# }
#
fn loadPort<C: Allocator + FileSystemRead>(ctx: C, at: Path): Result<Int, ConfigError> {
    let text = fs.readText(ctx, at).mapErr(fn(e) => ConfigError.Unreadable(e))?;
    let cfg = parseConfig(text)?; // on .Err(e), loadPort answers .Err(e)
    .Ok(cfg.port)
}
```

`?` requires a matching return type (`Result<_, E>` for `Result<T, E>`, `Option<_>` for `Option<T>`). Errors never convert automatically; use `mapErr`. `?` is the only early exit; Buri has no `return`.

For an eager fallback value, call `withDefault` (`cfg.port.withDefault(8080)`). Use `match` when the fallback should evaluate lazily.

### 6.9 Aborting

Buri has no bottom type, `panic`, or `unreachable` (Section 3.4). Handle every case explicitly or make invalid states unrepresentable.

Division by zero, integer overflow, out-of-range shifts, and stack exhaustion abort the process with exit status 70 and a message on stderr (including the source location for user-code arithmetic faults outside tests and web pages):

```text
abort: division by zero
  at cmd/app/main.buri:7:33
abort: stack exhausted
```

Returning `.Err(msg)` from `main` prints `msg` and exits with status 1. Aborts need no context and cannot be caught.

---
