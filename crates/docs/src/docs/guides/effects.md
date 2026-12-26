# Effects and capabilities

A function signature declares all side effects through its `ctx` parameter and bounds.

```buri
# from "core/fs" import * as fs;
# from "core/fs" import { FileSystemRead, Path };
# from "platform/effect" import { Allocator };

/// No `ctx`, so this cannot allocate or perform I/O.
fn shortfall(score: Int, needed: Int): Int {
    needed - score
}

/// Only allocates and reads files; cannot write files or print.
fn load<C: Allocator + FileSystemRead>(ctx: C, at: Path): Result<Str, Str> {
    fs.readText(ctx, at).mapErr(fn(e) => "could not read the file")
}
```

## Declaring and using effects

An effect is an interface declared with `effect` instead of `trait`. Bundled effects live in `platform/effect` (such as `Allocator`, `Stdout`, `Network`, `Clock`) and `core/fs` (`FileSystemRead`, `FileSystemWrite`). Custom effects belong in a `//platform/effect/` package ([write your own platform](./custom-platforms.md)).

Two rules separate effects from traits:

- An effect-carrying value may only be passed as `self` or `ctx`.
- No type may implement both an effect and a trait.

A function is effectful if and only if it takes `ctx` or an effect-carrying `self`. Effect operations are free module functions that take `ctx` first, such as `io.println(ctx, text)`.

## Passing capabilities from `main`

`main` receives a platform **host** struct from the CLI. Its fields hold the platform's effects (`host.alloc`, `host.stdout`, `host.fs`, `host.net`). `main` binds those fields in a `context` block and passes `ctx` down:

```buri
# from "core/fs" import * as fs;
# from "core/fs" import { FileSystemRead, Path };
# from "core/io" import * as io;
# from "core/path" import * as path;
from "native" import { NativeHost };
# from "platform/effect" import { Allocator, Stdout };

# fn load<C: Allocator + FileSystemRead>(ctx: C, at: Path): Result<Str, Str> {
#     fs.readText(ctx, at).mapErr(fn(e) => "could not read the file")
# }

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
        FileSystemRead: host.fs,
    };
    let text = load(ctx, path.of(ctx, "notes.txt"))?;
    io.println(ctx, text).mapErr(fn(e) => "could not print")
}
```

The `context` block sets the program's full capability budget. Because `FileSystemWrite` and `Network` are absent, nothing in the call graph can write files or open sockets. Each host exposes only the effects its platform supports (`WebHost` has no `fs` field).

## Restricting capabilities

Name fewer bounds on `ctx` to limit what a callee and its callees can do:

```buri
# from "core/fs" import * as fs;
# from "core/fs" import { FileSystemRead, Path };
# from "core/io" import * as io;
# from "core/path" import * as path;
# from "native" import { NativeHost };
# from "platform/effect" import { Allocator, Stdout };

fn logOnly<C: Stdout>(ctx: C, msg: Str, at: Path): () {
    let _ = io.println(ctx, msg).ignore();
    let _f = fs.readText(ctx, at); // ERROR: `C` does not implement `FileSystemRead`
    ()
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
        FileSystemRead: host.fs,
    };
    // Same value, confined by the callee's bound.
    let _ = logOnly(ctx, "starting", path.of(ctx, "notes.txt"));
    .Ok(())
}
```

Bound confinement has zero runtime cost. At a trust boundary, wrap `ctx` in a new struct that forwards only allowed effects:

```buri
# from "core/fs" import * as fs;
# from "core/fs" import { FileSystemRead, Path };
# from "platform/effect" import { Allocator, IoError, Region };

export struct ReadOnly<C>(C);

impl<C: Allocator> Allocator for ReadOnly<C> {
    fn allocate(self, bytes: Int): Region {
        self.0.allocate(bytes)
    }
}

impl<C: Allocator + FileSystemRead> ReadOnly<C> {
    export fn readText(self, at: Path): Result<Str, IoError> {
        fs.readText(self.0, at)
    }
}
```

Use bounds by default, and wrappers at trust boundaries.

## Testing with effect doubles

`platform/effect/testing` provides in-memory doubles (`alloc()`, `fs()`, `clock()`, `net()`) for standard effects. Tests build a `context` block just like `main`:

```buri role=test
# from "core/fs" import * as fs;
# from "core/fs" import { FileSystemRead, Path };
# from "core/path" import * as path;
# from "core/testing/assert" import * as assert;
# from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc, fs as memory };

# fn load<C: Allocator + FileSystemRead>(ctx: C, at: Path): Result<Str, Str> {
#     fs.readText(ctx, at).mapErr(fn(e) => "could not read the file")
# }

test "load reads the file it is given" {
    let ctx = context {
        Allocator: alloc(),
        FileSystemRead: memory().files([("notes.txt", "hello")]),
    };
    assert.equal(load(ctx, path.of(ctx, "notes.txt")), .Ok("hello"));
}
```

Bind one `memory()` value to both `FileSystemRead` and `FileSystemWrite` when a test writes and reads files. See [the runner's context](../reference/build/testing.md#the-runners-context) for all test doubles.

## Allocation as an effect

Tracking `Allocator` separately distinguishes functions that only allocate from functions that do I/O. Functions bounded only by `Allocator` (like `xs.map(ctx, f)`) are deterministic. Only values whose size depends on runtime data require `Allocator`. Struct literals, tuples, enums, array literals, closures, and templates never allocate through it.

Allocators follow the same capability rules as I/O effects: obtain one from `host.alloc` in `main` (or `testing.alloc()` in tests), and derive sub-allocators from an existing `Allocator` with `core/alloc` (`generalPurpose(ctx)`, `arena(ctx)`, `fixedBuffer(ctx, n, body)`, `scoped(ctx, body)`).

## Specification

See [`language/effects.md`](../language/effects.md) for the formal effect rules, lambda capture restrictions, and purity tiers.
