## 5. Types

### 5.1 Primitives

| Type | Meaning |
|---|---|
| `Bool` | `true` / `false` |
| `I8` `I16` `I32` `I64` `I128` | signed two's-complement integers |
| `U8` `U16` `U32` `U64` `U128` | unsigned integers |
| `F32` `F64` | IEEE-754 binary32 / binary64 |
| `Char` | a Unicode scalar value |
| `Str` | an immutable UTF-8 string |
| `Template` | an interpolated string literal (Section 3.6) |

Buri has no `null` or `undefined`. Use `Option<T>` for optional values.

### 5.1.1 Numbers

Everyday code writes `Int` and `Float`; width-sensitive code writes an exact width:

```buri wrap=body
let count: Int = 7; // `I64`, the default integer
let ratio: Float = 0.5; // `F64`, the default float
let size: Uint = 7; // `U64`
let byte: Byte = 255; // `U8`
let same: I64 = count;
```

`Int`, `Float`, `Uint`, and `Byte` are built-in aliases for their underlying types. Diagnostics print whichever spelling your code uses. User types cannot shadow primitive or alias names.

Every integer type holds its full range on all backends. On JavaScript, types wider than 32 bits use `BigInt`, so use `I32` in hot loops when 32 bits suffice.

#### Literals are polymorphic until they are pinned

Inference pins numeric literals to any matching integer or float type, defaulting to `Int` or `Float`:

```buri
# fn takesU16(n: U16): U16 {
#     n
# }
#
# fn demo(): U16 {
    let a = 5; // nothing constrains it -> Int
    let b: U8 = 5; // the annotation pins it -> U8, no conversion
    let c: F32 = 1.5; // -> F32
    let d = takesU16(5); // the parameter pins it -> U16
    let e: [U8] = [1, 2, 3]; // every element is a U8
#     d
# }
```

This rule applies to literals only; variables in `a + b` must already share a type. Out-of-range literals fail at compile time:

```buri wrap=body
let x: U8 = 300; // ERROR: 300 is not representable in `U8`
let y: I8 = -129; // ERROR: -129 is not representable in `I8`
let z: U32 = -1; // ERROR: -1 is not representable in `U32`
let w: U64 = 18_446_744_073_709_551_615; // fine
```

Literals have no type suffixes. Use conversion methods to change a value's type (Section 6.2.1).

#### Generic numeric code

Generic arithmetic uses the operator traits in Section 5.12 (`Add`, `Subtract`, `Multiply`, `Divide`, `Remainder`, `Negate`, `Ordered`) and the integer traits in Section 6.2.2 (`Bounded`, `Checked`, `Wrapping`, `Saturating`):

```buri sig
fn total<N: Add>(zero: N, xs: [N]): N;

fn clamp<N: Ordered>(lo: N, hi: N, x: N): N;
```

### 5.2 Unit

The unit type and its sole value are both `()`. Functions called only for effects return `()`:

```buri
# from "core/io" import * as io;
# from "platform/effect" import { Stdout };

fn log<C: Stdout>(ctx: C, msg: Str): () {
    io.println(ctx, msg).ignore()
}
```

### 5.3 Tuples

Tuples hold two or more elements. `(T)` is a parenthesized type rather than a 1-tuple:

```buri wrap=body
let pair: (Int, Str) = (1, "one");
let first = pair.0;
let (n, name) = pair;
```

Parenthesize nested tuple access (`(t.0).1`) because `0.1` lexes as a float.

### 5.4 Arrays

`[T]` is an immutable, densely packed sequence. Indexing returns `Option<T>` and never goes out of bounds:

```buri wrap=body
let xs: [Int] = [1, 2, 3];
let n = xs.length(); // pure: no allocation
let maybe = xs[0]; // Option<Int>, not Int
```

Array literals need no allocator. Operations whose output length depends on runtime data (`map`, `filter`, `concat`, `sort`, `range`) require an `Allocator`.

### 5.5 No records

Buri has no anonymous record types or row polymorphism. Every product type is a nominal `struct`.

### 5.6 Structs

Two structs with identical fields are distinct types. Struct fields are module-private unless marked `export`:

```buri
# struct UserId(Str);
#
struct User {
    export id: UserId,
    export name: Str,
    passwordHash: Str, // private to this module
}

struct Meters(F64); // tuple struct

struct Pair<A, B>(A, B); // generic tuple struct

fn examples(id: UserId, name: Str, passwordHash: Str, hash: Str): F64 {
    let u = User { id: UserId("u1"), name: "Ada", passwordHash: hash };
    let shorthand = User { id, name, passwordHash }; // shorthand: `name: name`
    let u2 = User { ..u, name: "Ada L." };
    let d = Meters(9.8);
    let raw = d.0;
    raw
}
```

Tuple-struct fields export the same way:

```buri
struct Meters(export F64); // the F64 is readable as `m.0` anywhere

struct UserId(Str); // the Str is readable only in this module
```

Tuple-struct declarations end with `;`; record structs do not.

A struct literal may omit fields whose declared type is `Option<...>` (or an alias to it). Omitted optional fields default to `.None`:

```buri
struct World {
    export hi: Str,
    export hello: Option<Str>,
}

fn plain(): World {
    World { hi: "hi" }
} // `hello` is `.None`

fn given(): World {
    World { hi: "hi", hello: .Some("hello") }
}
```

Generic fields like `T` in `struct S<T>` cannot be omitted even when instantiated as `Option<Int>`. An omitted `Option<Option<T>>` defaults to the outer `.None`. A spread (`World { ..base }`) copies omitted fields from `base`.

You may omit the struct name when the expected type is known from a `let` annotation, call argument, field value, match arm, or return type:

```buri
struct World {
    export hi: Str,
    export hello: Option<Str>,
}

fn takes(w: World): Str {
    w.hi
}

fn annotated(): World {
    let w: World = { hi: "hi", hello: .None };
    w
}

fn argument(): Str {
    takes({ hi: "hi" })
}

fn result(): World {
    { hi: "hi" }
}
```

Buri never infers a struct type from field names alone. Missing or non-struct expected types produce `untyped-struct-literal`. Braces parse as a struct literal when `{` is followed by `..` or `name :`, and as a block otherwise.

Outside the declaring module, callers cannot read, write, match, or construct private fields. Functional update (`User { ..u, name: "new" }`) still works on exported fields. A struct with no exported fields hides its representation without an `opaque` modifier.

### 5.7 Enums

Enums are sum types supporting nullary, tuple, and record variants:

```buri name=shape
enum Shape {
    Empty,
    Circle(Float),
    Rect { width: Float, height: Float },
}

enum Tree<T> {
    Leaf,
    Node(Tree<T>, T, Tree<T>), // recursive; boxed by the runtime
}
```

Every type must be inhabitable. Empty enums (`enum Never {}`) and non-terminating cycles (`struct Loop { next: Loop }`) produce `unconstructible-type`. Self-reference through `Option` (such as `enum Wrap { W(Option<Wrap>) }`) is valid. Growing recursive instantiations (`Grow<Option<T>>` inside `Grow<T>`) produce `endless-type`.

Exporting an enum exports all of its variants and payload fields. Putting `export` on a variant produces `variant-export`.

Construct variants with a qualified path or dot syntax when the expected type is known from a `let` annotation, parameter, return type, or `match` scrutinee:

```buri wrap=body use=shape
let a = Shape.Circle(1.0);
let b: Shape = .Rect { width: 2.0, height: 1.0 };
let c: Shape = .Empty;
```

The prelude defines `Option`, `Result`, and `Order`:

```buri
enum Option<T> {
    Some(T),
    None,
}

enum Result<T, E> {
    Ok(T),
    Err(E),
}

enum Order {
    Less,
    Equal,
    Greater,
}
```

#### 5.7.1 `Result` is must-use

Programs cannot discard a `Result` with `_` in a `let` pattern or as an expression statement:

```buri role=test
# from "core/fs" import * as fs;
# from "core/fs" import { FileSystemWrite, Path };
# from "platform/effect" import { Allocator };
#
# fn save<C: Allocator + FileSystemWrite>(ctx: C, path: Path, body: Str): () {
    let _ = fs.writeText(ctx, path, body); // ERROR: a `Result` may not be discarded
    let (n, _) = (1, fs.writeText(ctx, path, body)); // ERROR: a `Result` may not be discarded
    fs.writeText(ctx, path, body); // ERROR: has type `Result<(), IoError>`, not `()`
#     ()
# }
```

Consume it with `?`, `match`, `withDefault`, or `.ignore()`:

```buri
# from "core/fs" import * as fs;
# from "core/fs" import { FileSystemWrite, Path };
# from "platform/effect" import { Allocator, IoError };
#
# type Written = Result<(), IoError>;
#
# fn save<C: Allocator + FileSystemWrite>(ctx: C, path: Path, body: Str): Written {
    let propagated = fs.writeText(ctx, path, body)?;
    let handled = match (fs.writeText(ctx, path, body)) {
        .Ok(()) => (),
        .Err(e) => (),
    };
    let defaulted = fs.writeText(ctx, path, body).withDefault(());
    let ignored = fs.writeText(ctx, path, body).ignore(); // explicitly, greppably
#     .Ok(())
# }
```

`buri lint` flags `.ignore()` as `ignored-result`. The rule applies to all `Result` values, including pure functions and `io.println`. `Option` is not must-use.

### 5.8 Function types

```buri
# struct Config(Int);
#
# enum ParseError {
#     Malformed,
# }
#
type Combine = fn(Int, Int) => Int;

type Thunk = fn() => ();

type Parser = fn(Str) => Result<Config, ParseError>;
```

The `fn` keyword distinguishes function types from tuples. Function types are rank-1; values cannot be polymorphic.

### 5.9 Type aliases

```buri
type UserId = Str;

type Handler<T> = fn(T) => Result<(), Str>;
```

Type aliases are transparent (`UserId` and `Str` are the same type). Use a tuple struct (`struct UserId(Str);`) for a distinct type. Aliases expand in their declaring module and follow normal export rules (Section 4.2). Self-referential aliases produce `circular-type-alias`.

### 5.10 Generics

Declare type parameters in angle brackets:

```buri sig
# from "platform/effect" import { Allocator, Stdout };
#
fn identity<T>(x: T): T {
    x
}

fn map<A, B, C: Allocator>(ctx: C, xs: [A], f: fn(A) => B): [B];

fn tee<T, C: Stdout>(ctx: C, x: T): T;
```

Join trait bounds with `+`:

```buri sig
# from "platform/effect" import { Allocator };
#
fn largest<T: Ordered>(xs: [T]): Option<T>;

fn report<T: Ordered + Show, C: Allocator>(ctx: C, xs: [T]): Str;
```

Generic bodies may call only methods declared by their bounds. Pass other operations as function parameters.

Unconstrained type arguments default to `()`, which must satisfy any bounds or trigger `undetermined-bounded-type`. Recursive calls with growing type arguments (directly or through trait methods) produce `endless-function`.

Supply explicit type arguments on expressions:

```buri
# from "core/list" import * as list;
#
# fn identity<T>(x: T): T {
#     x
# }
#
# fn demo(): [Int] {
    let f = identity<Int>;
    let e: [Int] = list.empty<Int>();
#     e
# }
```

### 5.11 Equality and ordering

Equality is structural across struct fields, enum variants, arrays, and tuples. Buri has no references or referential equality (Section 8.1). Model identity explicitly with a wrapper type like `struct NodeId(U64)`.

`==` and `!=` call `Equal.equal`. `<`, `<=`, `>`, and `>=` call `Ordered.compare` (Section 5.12.4), except on floats. Primitives, arrays, and tuples implement both; structs and enums opt in:

```buri
derive Equal, Ordered for Version;
# struct Version {
#     major: Int,
#     minor: Int,
# }

fn same(): Bool {
    // true: different values, equal contents
    Version { major: 1, minor: 2 } == Version { major: 1, minor: 2 }
}
```

Function types and `Template` do not implement `Equal`.

- Derived `Equal` is an equivalence relation. Float `==` treats `NaN == NaN` as `true` (Section 6.2).
- Float `compare` defines a total order (`-inf < ... < -0.0 == 0.0 < ... < inf < NaN`) so `Map` and `OrderedMap` agree on keys. Float comparison operators (`<`, `<=`, `>`, `>=`) keep IEEE-754 behavior (Section 6.2).
- Hand-written `impl Equal` need not be structural or an equivalence relation.
- `Str` and `Char` order by Unicode scalar value (UTF-8 byte order) across all backends, without locale-aware collation.

### 5.12 Traits

A trait declares a named set of method signatures:

```buri
# from "platform/effect" import { Allocator };

trait Ordered {
    fn compare(self, other: Self): Order;
}

trait Show {
    fn show<C: Allocator>(self, ctx: C): Str;
}
```

`Self` refers to the implementing type. Trait methods take an untyped `self` first (Section 6.7.1). An `effect` trait follows the `ctx` rules in Section 10.2.

#### 5.12.1 Conformance is nominal

A type satisfies a trait only through an explicit `impl` or `derive`. Conformance checks look up `(trait, type)` directly.

#### 5.12.2 `impl`

`impl Trait for Type` implements a trait in the type's defining module:

```buri
# struct Version {
#     major: Int,
#     minor: Int,
# }
#
impl Ordered for Version {
    fn compare(self, other: Version): Order {
        match (self.major.compare(other.major)) {
            .Equal => self.minor.compare(other.minor),
            unequal => unequal,
        }
    }
}
```

Trait methods share a namespace with inherent methods (Section 6.7.3) and are never marked `export`. Method signatures must match the trait with `Self` substituted by the implementing type.

Bounds on `impl` type parameters make conformance conditional:

```buri
# from "platform/effect" import { Clock };
#
# struct Delayed<C>(C);
#
impl<C: Clock> Clock for Delayed<C> {
#     fn nowMilliseconds(self): I64 {
#         self.0.nowMilliseconds() + 1000
#     }
#
#     fn sleepMilliseconds(self, milliseconds: Int): () {
#         self.0.sleepMilliseconds(milliseconds)
#     }
#
#     fn monotonicNanoseconds(self): I64 {
#         self.0.monotonicNanoseconds()
#     }
}
```

`Delayed<C>` satisfies `Clock` only when `C` satisfies `Clock`.

#### 5.12.3 `derive` generates the implementation

```buri
derive Equal, Ordered, Show for Version;
# struct Version {
#     major: Int,
#     minor: Int,
# }
```

`derive` generates structural implementations in field and variant declaration order. It supports `Equal`, `Ordered`, `Show`, `Hash`, `ToJson`, `FromJson`, and the operator traits, delegating each field to its own implementation.

`ToJson`, `FromJson`, `Flags`, and `Index` can only be derived:

- `ToJson` and `FromJson` map structs and enums to JSON (see `buri docs core/json`).
- `derive Flags` packs an all-`Bool` struct (up to 64 fields) into a single unsigned integer (`U8` through `U64`) with set operations from `core/flags`.
- `derive Index` marks a single-field unsigned integer tuple struct (`U8` through `U64`) for bitset storage in `core/indexset`.

#### 5.12.4 Operators are trait methods

| Operator | Trait method |
|---|---|
| `a + b` | `Add.add` |
| `a - b` | `Subtract.subtract` |
| `-a` | `Negate.negate` |
| `a * b` | `Multiply.multiply` |
| `a / b` | `Divide.divide` |
| `a % b` | `Remainder.remainder` |
| `a == b`, `a != b` | `Equal.equal` |
| `a < b`, `a <= b`, `a > b`, `a >= b` | `Ordered.compare` |

Operators work on newtypes that derive or implement the traits:

```buri
derive Add, Subtract, Ordered, Show for Meters;
struct Meters(F64);

# fn demo(): Bool {
    let total = Meters(1.5) + Meters(2.0); // Meters
    let far = total > Meters(3.0); // Bool
    let bad = Meters(1.5) + 2.0; // ERROR: expected `Meters`, found a float literal
#     far
# }
```

Derived operators apply field by field:

```buri
derive Add, Equal for Point;
struct Point {
    x: Int,
    y: Float,
}

# fn demo(): Point {
    Point { x: 1, y: 2.5 } + Point { x: 3, y: 4.0 } // Point { x: 4, y: 6.5 }
# }
```

Operators cannot allocate or perform effects because they take no `ctx` parameter. Use a method like `a.add(ctx, b)` for effectful operations.

#### 5.12.5 What traits deliberately lack

Buri omits blanket implementations, associated types, `where` clauses, supertraits, trait objects, and dynamic dispatch. The compiler typechecks generic bodies once, verifies bounds at each call site, and monomorphizes.

---
