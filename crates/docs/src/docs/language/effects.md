## 10. Effects and purity

### 10.1 The model

An **effect** is an interface declared with `effect` whose methods represent the operations it grants:

```buri sig role=platform
# from "platform/effect" import { IoError, NetError, Region, Request, Response };
#
// platform/effect
export effect Allocator {
    fn allocate(self, bytes: Int): Region;
}

export effect Stdout {
    fn print(self, text: Template): Result<(), IoError>;
    fn println(self, text: Template): Result<(), IoError>;
}

export effect Network {
    fn fetch(self, request: Request): Result<Response, NetError>;
}
```

`core/fs` declares the two filesystem effects:

```buri sig role=platform
# from "core/fs" import { Metadata, Path };
# from "platform/effect" import { IoError };
#
// core/fs
export effect FileSystemRead {
    fn readFile(self, path: Path): Result<Str, IoError>;
    fn fileExists(self, path: Path): Bool;
    fn readDir(self, path: Path): Result<[Str], IoError>;
    fn readFileBytes(self, path: Path): Result<[U8], IoError>;
    fn metadata(self, path: Path): Result<Metadata, IoError>;
    fn readRange(self, path: Path, at: Int, count: Int): Result<[U8], IoError>;
    fn realPath(self, path: Path): Result<Str, IoError>;
}

export effect FileSystemWrite {
    fn writeFile(self, path: Path, body: Str): Result<(), IoError>;
    fn writeFileBytes(self, path: Path, body: [U8]): Result<(), IoError>;
    fn appendFile(self, path: Path, body: [U8]): Result<(), IoError>;
    fn renameFile(self, source: Path, destination: Path): Result<(), IoError>;
    fn removeFile(self, path: Path): Result<(), IoError>;
    fn removeDir(self, path: Path): Result<(), IoError>;
    fn makeDir(self, path: Path): Result<(), IoError>;
    fn syncFile(self, path: Path): Result<(), IoError>;
    fn copyFile(self, source: Path, destination: Path): Result<(), IoError>;
}
```

Standard effects live in three modules:

- `platform/effect`: `Allocator`, `Network`, `Clock`, `Random`, `Entropy`, `Environment`, `Stdin`, `Stdout`, `Stderr`, `Process`, `Tasks`, `Listen`, `Sockets`, `Tcp`, `WebSocketClient`, `Ui`, `Watch`, and `Location`.
- `core/fs`: `FileSystemRead` and `FileSystemWrite`.
- `core/process`: `Spawn`.

Only those modules and effect packages under `//platform/effect/` (`buri docs guides/custom-platforms`) may declare `effect`. Declaring `effect` anywhere else fails with `effect-outside-effect-directory`.

`FileSystemRead` and `FileSystemWrite` are separate grants so read-only callers cannot write. `Random` provides a reproducible distribution (`core/random`), while `Entropy` provides unpredictable bytes (`core/crypto`).

Effects share declaration syntax, nominal conformance, `impl`, and bounds with traits, with two differences:

- Effect-carrying types may appear only as `self` or `ctx` (Section 10.2).
- No type may implement both an effect and a trait. Composite types that carry an effect satisfy no ordinary trait bound either.

A function declares its effects as bounds on its context parameter:

```buri
# from "core/fs" import * as fs;
# from "core/fs" import { FileSystemRead, Path };
# from "platform/effect" import { Allocator, IoError };
#
# struct Config(Str);
#
# enum ConfigError {
#     Unreadable(IoError),
# }
#
# fn parse<C: Allocator>(ctx: C, text: Str): Result<Config, ConfigError> {
#     .Ok(Config(text))
# }
#
fn loadConfig<C: Allocator + FileSystemRead>(
    ctx: C,
    at: Path,
): Result<Config, ConfigError> {
    let text = fs.readText(ctx, at).mapErr(fn(e) => ConfigError.Unreadable(e))?;
    parse(ctx, text)
}
```

`<T: Ordered + Show>` and `<C: Allocator + FileSystemRead>` use the same bound mechanism.

### 10.2 The `ctx` rule

An effect-carrying parameter must be named `self` or `ctx`, with at most one of each:

```buri fail
# from "core/fs" import * as fs;
# from "core/fs" import { FileSystemRead, Path };
# from "platform/effect" import { Allocator, IoError, Network, Region };
#
# struct Page(Str);
#
# struct Arena(Int);
#
// ok
fn readText<C: Allocator + FileSystemRead>(ctx: C, at: Path): Result<Str, IoError> {
    fs.readText(ctx, at)
}

impl Page {
    // ok
    fn render<C: Allocator>(self, ctx: C): Str {
        self.0
    }
}

impl Allocator for Arena {
    // ok
    fn allocate(self, bytes: Int): Region {
        Region(bytes)
    }
}

// ERROR
fn sneaky<C: FileSystemRead>(a: Int, handle: C): Bool {
    false
}

// ERROR
fn twoWorlds<A: FileSystemRead, B: Network>(ctx: A, other: B): () {
    ()
}

enum Widget<C> {
    Press(fn(C, Int) => Str),
    Group([Widget<C>]),
}

enum Boxed<C> {
    Held(C),
}

// ok
fn render<C: Allocator>(ctx: C, root: Widget<C>): Str {
    ""
}

// ERROR
fn peek<C: Allocator>(ctx: C, held: Boxed<C>): Int {
    0
}
```

```error
`handle` carries an effect, so it must be named `ctx`
`other` carries an effect, so it must be named `ctx`
`held` carries an effect, so it must be named `ctx`
```

A type is **effect-carrying** if it is a type variable with an effect bound, a type that implements an effect, or a composite type that can return one.

For a function type, only the result position counts: `fn(C, A) => B` accepts a context and is ordinary data, while `fn() => C` returns one and is effect-carrying. The same rule applies to type parameters of declared types. `Widget<C>` takes `C` only in callbacks, so it is data. `Boxed<C>` stores `C` in a field, so it is effect-carrying. Unused type parameters are data.

`self` is allowed for effect methods (`fn allocate(self, ...)`) and attenuation wrappers (Section 10.8). Elsewhere, effects travel through `ctx`.

### An effect is performed by a function, not by a method

Call effect operations through their wrapper modules (`io.println(ctx, text)`, `fs.readText(ctx, path)`, `alloc.allocate(ctx, n)`), never as methods on `ctx`. Calling an effect method directly fails with `effect-method-call`.

Two places may call effect methods directly:

- Standard library wrapper functions.
- The body of an `impl E for T` block implementing an effect. Inherent `impl` blocks must still call wrapper functions.

Only a `context` expression (Section 11.3) may combine multiple effect-carrying values. Everywhere else, a function is effectful if and only if it takes a `ctx` parameter or an effect-carrying `self`.

### 10.3 Where effects come from

A program's entry receives its platform's **host** struct and binds the fields it needs into a context (Section 11.3):

```buri
# from "core/fs" import { FileSystemRead };
# from "core/io" import * as io;
from "native" import { NativeHost };
# from "platform/effect" import { Allocator, Stdout };

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
        FileSystemRead: host.fs,
    };
    io.println(ctx, "ready").mapErr(fn(_e) => "could not write")
}
```

The bundled platforms (`"native"`, `"node"`, `"web"`) export `NativeHost`, `NodeHost`, and `WebHost`. Only the CLI constructs a host value, because its field types live in `platform/host`, which only a platform's `platform.buri` may import (`host-import-outside-platform`).

A program's effect budget is the set of host fields its entry binds. Requesting a field a platform omits fails with `unknown-field`.

| Field | Effect | `native` | `node` | `web` |
|---|---|:-:|:-:|:-:|
| `alloc`, `stdout`, `stderr`, `net`, `clock`, `rand`, `entropy`, `tasks`, `sockets`, `websocketClient` | `Allocator`, `Stdout`, `Stderr`, `Network`, `Clock`, `Random`, `Entropy`, `Tasks`, `Sockets`, `WebSocketClient` | ✓ | ✓ | ✓ |
| `stdin`, `fs`, `env`, `proc`, `spawn` | `Stdin`, `FileSystemRead` and `FileSystemWrite`, `Environment`, `Process`, `Spawn` | ✓ | ✓ | |
| `listen`, `tcp` | `Listen`, `Tcp` | ✓ | | |
| `ui`, `watch`, `location` | `Ui`, `Watch`, `Location` | | | ✓ |

- The build file's `outputs` selects the platform for each entry. Multi-platform programs declare separate entries that delegate to a shared function taking `ctx`.
- Effect types themselves are platform-independent, so any module may import `FileSystemRead` to write a bound.
- Custom platforms under `//platform/<name>` declare their own host types (`buri docs guides/custom-platforms`).
- Any module may implement an I/O effect interface for testing (Section 10.9), because only the platform supplies real host implementations.
- `Allocator` comes from `host.alloc` in `main` (or `testing.alloc()` in tests). Derive sub-allocators from an existing `Allocator` with `core/alloc` (`generalPurpose(ctx)`, `arena(ctx)`, `fixedBuffer(ctx, n, body)`, `scoped(ctx, body)`). Library code cannot implement `Allocator` without wrapping an existing `Allocator` in a struct field (`allocator-impl-outside-entry`).

### 10.4 What "pure" means

> **Purity theorem.** If a function has no `ctx` parameter, no effect-carrying `self`, captures no effect-carrying value, and constructs no context, then any two evaluations on identical arguments that terminate without aborting produce identical results and perform no observable effect. Implementations may freely cache, reorder, or eliminate terminating calls to it.

Two qualifiers apply:

- The theorem quantifies over identical values because function types do not implement `Equal` (Section 5.11).
- A pure function may still abort (such as `100 / 0`, Section 6.9) or diverge, so an implementation may drop a call only when it proves the call terminates normally.

Top-level functions capture only other top-level declarations. Only entries, test sources, and test-only modules may construct a context (Section 11.3). For ordinary top-level functions, purity reduces to the absence of a `ctx` parameter.

### 10.5 Determinism versus effects

`Allocator` is a resource effect: it can run out of memory, but it produces no observable side effect. Every other effect in `platform/effect` is observable.

A function whose only effect bound is `Allocator` is **deterministic** (for example, `list.map(ctx, f)`):

```buri sig
# from "core/fs" import { FileSystemRead, Path };
# from "platform/effect" import { Allocator, IoError };
#
// pure
fn sum(xs: [Int]): Int;

// deterministic
fn map<A, B, C: Allocator>(ctx: C, xs: [A], f: fn(A) => B): [B];

// effectful
fn readText<C: Allocator + FileSystemRead>(ctx: C, at: Path): Result<Str, IoError>;
```

Fixed-size values (structs, tuples, enum payloads, array literals, closures, and `Template` values) never require `Allocator`. Only results whose size depends on runtime data require it.

### 10.6 The capture rule

A lambda may not capture an effect-carrying value:

```buri
# from "core/fs" import * as fs;
# from "core/fs" import { FileSystemRead, Path };
# from "platform/effect" import { Allocator, IoError };
#
# type Read = Result<Str, IoError>;
#
# fn demo<C: Allocator + FileSystemRead>(ctx: C, paths: [Path]): [Read] {
    let texts = paths.map(ctx, fn(p) => fs.readText(ctx, p)); // ERROR: a lambda may not capture `ctx`
    // Thread the context through a *Ctx combinator instead
    let texts = paths.mapCtx(ctx, fn(c, p) => fs.readText(c, p));
#     texts
# }
```

This rule prevents a closure from smuggling an effect past a pure signature. It applies to all bindings in scope: parameters, `let` bindings, pattern bindings, and enclosing lambda parameters.

A lambda may also not capture a value whose type is an unconstrained type parameter, because callers could instantiate that parameter with a context. Two exceptions apply:

- Type parameters with an ordinary trait bound (such as `T: Equal`), because effect-carrying types satisfy no trait bounds (Section 10.1).
- Function types (such as `fn(A) => B`), because closures already obey this rule.

Use `*Ctx` combinators (`list.mapCtx`, `list.filterCtx`, `result.andThenCtx`) or explicit recursion when a lambda needs a context.

An effect method callback receives a context only if the method takes `ctx: C` and passes `C` to the callback:

```buri sig role=platform
export effect Tasks {
    fn parallel<C, A, B>(self, ctx: C, items: [A], f: fn(C, Int, A) => B): [B];
}
```

`Self` always refers to the type implementing the effect, never the caller's full `context { ... }` value. Taking `ctx: C` explicitly lets the callback receive the caller's authority.

### 10.7 Calling convention

Parameters follow one order: receiver first, context second, remaining arguments after (Section 10.2). Free functions take `ctx` first:

```buri sig
# from "core/fs" import { FileSystemRead, Path };
# from "platform/effect" import { Allocator, IoError };

export fn readText<C: Allocator + FileSystemRead>(
    ctx: C,
    at: Path,
): Result<Str, IoError>;
```

Methods take `self`, then `ctx`:

```buri
# from "core/order" import * as order;
# from "platform/effect" import { Allocator };
#
# fn demo<C: Allocator>(ctx: C, xs: [Int], lines: [Str]): [Str] {
#     let double = fn(x: Int): Int => x * 2;
#     let isLong = fn(line: Str): Bool => line.length() > 80;
    let doubled = xs.map(ctx, double);
    let sorted = lines.filter(ctx, isLong).sortBy(ctx, order.str);
#     sorted
# }
```

Effect operations are always free functions taking `ctx` first (`io.println(ctx, text)`, `fs.readText(ctx, path)`). Calling them as methods fails with `effect-method-call`.

### 10.8 Restricting what propagates

Two mechanisms restrict effect propagation.

**Static confinement** bounds a callee to fewer effects. The caller passes the same context value, and the callee can only use or forward effects named in its bounds:

```buri
# from "core/fs" import * as fs;
# from "core/fs" import { FileSystemRead, Path };
# from "core/io" import * as io;
# from "core/path" import * as path;
# from "native" import { NativeHost };
# from "platform/effect" import { Allocator, Stdout };
#
# fn dangerous<C: FileSystemRead>(ctx: C): Bool {
#     false
# }
#
fn logOnly<C: Stdout>(ctx: C, msg: Str, secrets: Path): () {
    let leaked = fs.readText(ctx, secrets); // ERROR: `C` does not implement `FileSystemRead`
    let found = dangerous(ctx); // ERROR: `C` does not implement `FileSystemRead`
    io.println(ctx, msg).ignore()
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
        FileSystemRead: host.fs,
    };
    let secrets = path.of(ctx, "secrets");
    let _ = logOnly(ctx, "starting", secrets); // same value, confined by its bound
    .Ok(())
}
```

**Attenuation** wraps a context in a new type that implements only a subset of effects:

```buri
# from "core/fs" import * as fs;
# from "core/fs" import { FileSystemRead, Path };
# from "platform/effect" import { Allocator, IoError, Region };
#
// module: safe/readonly
export struct ReadOnly<C>(C);

export fn readOnly<C>(ctx: C): ReadOnly<C> {
    ReadOnly(ctx)
}

// Forwards Allocator
impl<C: Allocator> Allocator for ReadOnly<C> {
    fn allocate(self, bytes: Int): Region {
        self.0.allocate(bytes)
    }
}

// Inherent impl: ReadOnly<C> does not implement FileSystemRead
impl<C: Allocator + FileSystemRead> ReadOnly<C> {
    export fn readFile(self, at: Path): Result<Str, IoError> {
        fs.readText(self.0, at)
    }
}
```

Static confinement operates at compile time and is the default choice. Attenuation restricts the runtime value at trust boundaries while keeping a single effect-carrying parameter.

Inside `impl Allocator for ReadOnly<C>`, calling `self.0.allocate(bytes)` is legal because the block implements an effect. Inside the inherent `impl`, `readFile` must call `fs.readText(self.0, at)` (Section 10.2).

### 10.9 Testing

Pure functions need no test harness. Effectful functions accept any struct implementing their effect bounds, with no change at the call site:

```buri
# from "core/fs" import { FileSystemRead, Metadata, Path };
# from "platform/effect" import { IoError };
#
struct FakeFs {
    export files: [(Str, Str)],
}

// Implements only the read half of the filesystem
impl FileSystemRead for FakeFs {
    fn readFile(self, at: Path): Result<Str, IoError> {
        match (self.files.find(fn(e) => e.0 == at.text())) {
            .Some(entry) => .Ok(entry.1),
            .None => .Err(.NotFound),
        }
    }

    fn fileExists(self, at: Path): Bool {
        self.files.any(fn(e) => e.0 == at.text())
    }

    fn readDir(self, at: Path): Result<[Str], IoError> {
        .Err(.NotFound)
    }

    fn readFileBytes(self, at: Path): Result<[U8], IoError> {
        .Err(.NotFound)
    }

    fn metadata(self, at: Path): Result<Metadata, IoError> {
        .Err(.NotFound)
    }

    fn readRange(self, at: Path, offset: Int, count: Int): Result<[U8], IoError> {
        .Err(.NotFound)
    }

    fn realPath(self, at: Path): Result<Str, IoError> {
        .Err(.NotFound)
    }
}

// context { Allocator: testing.alloc(), FileSystemRead: FakeFs { files: [...] } }
// loadConfig<C: Allocator + FileSystemRead> accepts it with no changes anywhere.
```

Sections 11.2 and 11.3 cover test declarations, test doubles, and context construction.
