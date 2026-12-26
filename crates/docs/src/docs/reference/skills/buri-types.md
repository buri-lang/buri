---
name: buri-types
description: Use when working with Buri types, generics, traits, derives, effects, or contexts, including ctx bounds and the lambda capture rule.
---

# Buri: types, traits, effects, contexts

See `buri docs language/types` and `buri docs language/effects` for the full specification. Run `buri docs` or `buri docs search <intent>` to check standard library modules before writing helpers.

## Primitives and composites

| Type | Meaning |
|---|---|
| `Bool` | `true` / `false` |
| `I8` `I16` `I32` `I64` `I128` | Signed two's-complement integers (`Int` aliases `I64`) |
| `U8` `U16` `U32` `U64` `U128` | Unsigned integers (`Uint` aliases `U64`, `Byte` aliases `U8`) |
| `F32` `F64` | IEEE-754 floats (`Float` aliases `F64`) |
| `Char` / `Str` / `Template` | Unicode scalar / immutable UTF-8 string / interpolated literal |

```buri wrap=body
let pair: (Int, Str) = (1, "one"); // tuples have arity 2 or more
let first = pair.0; // nested access needs parens: (t.0).1
let xs: [Int] = [1, 2, 3]; // immutable, densely packed
let maybe = xs[0]; // Option<Int>, never Int
```

- Every product type is a nominal `struct` (no anonymous records). Struct fields default to private; outside the module, update private-field structs with `{ ..u, name: "x" }`.
- Struct literals may omit fields whose declared type is `Option<...>` (they default to `.None`). A generic field `T` does not qualify even when instantiated as `Option<Int>`.
- Array literals do not allocate. Operations with runtime-sized output (`map`, `filter`, `concat`, `sort`, `range`) require `Allocator`.
- `Option<T>`, `Result<T, E>`, and `Order` live in the prelude. `Result` is must-use (see `buri-language`); `Option` is not.

## Generics and traits

```buri sig use=skills
fn identity<T>(x: T): T;

fn largest<T: Ordered>(xs: [T]): Option<T>;

fn report<T: Ordered + Show, C: Allocator>(ctx: C, xs: [T]): Str;

let f: fn(Int) => Int = identity<Int>;

let e: [Int] = list.empty<Int>();
```

```buri use=skills
trait Ordered {
    fn compare(self, other: Self): Order;
}

trait Show {
    fn show<C: Allocator>(self, ctx: C): Str;
}
```

- On a type parameter, call only methods from its bounds. Pass extra operations as function arguments (`sortBy(xs, cmp)`).
- Trait conformance is nominal and must live in the type's defining module (`impl Trait for Type`). Inherent methods live in `impl Type` and take `export` when public.
- `derive Equal, Ordered, Show for Version;` generates structural implementations. Derivable traits: `Equal`, `Ordered`, `Show`, `Hash`, `ToJson`, `FromJson`, and operator traits. `ToJson` and `FromJson` are derive-only.
- Buri has no blanket impls, associated types, `where` clauses, supertraits, trait objects, or dynamic dispatch.

### Operators

| Operator | Trait method |
|---|---|
| `+` `-` unary `-` | `Add.add` `Subtract.subtract` `Negate.negate` |
| `*` `/` `%` | `Multiply.multiply` `Divide.divide` `Remainder.remainder` |
| `==` `!=` | `Equal.equal` |
| `<` `<=` `>` `>=` | `Ordered.compare` |

```buri
derive Add, Subtract, Ordered, Show for Meters;
struct Meters(F64);

let total: Meters = Meters(1.5) + Meters(2.0);

let bad: Meters = Meters(1.5) + 2.0; // ERROR: expected `Meters`, found a float literal
```

Operators cannot allocate or perform effects because they take no `ctx`. Built-in integers implement `Bounded`, `Checked`, `Wrapping`, and `Saturating`; floats implement `Bounded`.

## Method resolution

`x.f(...)` resolves in order: (1) a field named `f` on `x` (call function fields as `(x.f)(...)`), (2) an `impl` method in `x`'s defining module, or (3) a method on a type parameter's bounds.

| Type | Defining module |
|---|---|
| User `struct` or `enum` | The module declaring it |
| `[T]` | `core/list` |
| `Str` / `Char` / `Bool` | `core/str` / `core/character` / `core/bool` |
| Integers and floats | `core/number` |
| `Option<T>` / `Result<T, E>` | `core/option` / `core/result` |
| Tuples, functions, `Template` | None (no methods) |

Methods are not first-class values (wrap in a lambda) and require a known receiver type. Disambiguate colliding bound methods with qualified calls like `Ordered.compare(x, y)`.

## Effects

Effects are interfaces declared with `effect`. Bundled effects in `platform/effect`: `Allocator`, `Network`, `Clock`, `Random`, `Environment`, `Stdin`, `Stdout`, `Stderr`, `Process`, `Tasks`, `Listen` and `Tcp` (`native`), `Sockets` and `WebSocketClient`, and `Ui`, `Watch`, and `Location` (`web`). `core/fs` declares `FileSystemRead` and `FileSystemWrite` (both take `Path` from `core/path`). Custom effects live under `//platform/effect/`.

- **Effect-carrying values** pass only as `self` or `ctx`.
- **Disjoint from traits:** no type may implement both an effect and a trait.
- **Call through stdlib doors:** pass `ctx` to `core/alloc`, `core/io`, `core/fs`, `core/net/http`, `core/time`, `core/random`, `core/env`, `core/process`, `core/tasks`, `core/net/server`, or `ui/signal` (calling `ctx.println(...)` fails with `effect-method-call`).

### The `ctx` rule and purity tiers

An effect-carrying parameter must be named `self` (first) or `ctx` (second, or first without `self`), with at most one of each:

```buri role=std use=skills
fn readText<C: Allocator + FileSystemRead>(ctx: C, at: Path): Result<Str, IoError>; // ok
fn sneaky<C: FileSystemRead>(a: Int, handle: C): Bool; // ERROR: `handle` carries an effect
fn twoWorlds<A: FileSystemRead, B: Network>(ctx: A, other: B): (); // ERROR: `other` carries an effect
```

| Tier | Shape | Example |
|---|---|---|
| Pure | No `ctx` and no effect-carrying `self` | `xs.length()`, `s.trim()`, `xs.fold(f, z)` |
| Deterministic | `ctx` bounded by `Allocator` only | `xs.map(ctx, f)` |
| Effectful | `ctx` bounded by any other effect | `fs.readText(ctx, p)` |

### The capture rule

Lambdas cannot capture effect-carrying values (including unbounded `T` or effect-bounded `T`; trait-bounded `T` and function types are exempt):

```buri wrap=body ctx=alloc,fsread use=skills
let texts = paths.map(ctx, fn(p) => fs.readText(ctx, p)); // ERROR: may not capture `ctx`

// Thread the context through a *Ctx combinator instead
let texts = paths.mapCtx(ctx, fn(c, p) => fs.readText(c, p));
```

Use `*Ctx` combinators (`list.mapCtx`, `list.filterCtx`, `result.mapCtx`, `result.andThenCtx`) or explicit recursion.

## Contexts

Build contexts only in an entry's body (`main`), a test source, or a `testing/` module, and never inside a lambda.

```buri role=test use=skill-tests
context Fixture {
    Allocator: alloc(),
    FileSystemRead: memory().files([("config.toml", "port=8080")]),
}
```

- Call named contexts (`Fixture()`) to create a fresh instance. Both `context { ... }` and named contexts support leading `..base` spreads.
- Import every effect named on the left side. Context types are anonymous and satisfy any `<C: ...>` naming a subset of their bound effects.

### Confinement and attenuation

Use **static confinement** by default: narrow the callee's generic bounds so it cannot use or forward omitted effects.

```buri use=skills
fn logOnly<C: Stdout>(ctx: C, msg: Str, at: Path): () {
    let text = fs.readText(ctx, at); // ERROR: `C` does not implement `FileSystemRead`
    io.println(ctx, msg).ignore()
}
```

Use **attenuation** at trust boundaries by wrapping a context in a struct that implements only the allowed effects. Derive sub-allocators from an existing `Allocator` with `core/alloc` (`generalPurpose(ctx)`, `arena(ctx)`, `fixedBuffer(ctx, n, body)`, `scoped(ctx, body)`).
