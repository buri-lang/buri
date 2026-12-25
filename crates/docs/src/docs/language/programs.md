## 11. Programs

A program is a module that exports `main`:

```buri
# from "core/io" import * as io;
from "native" import { NativeHost };
# from "platform/effect" import { Allocator, Environment, Stdout };

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
        Environment: host.env,
    };
    io.println(ctx, "hello").mapErr(fn(e) => "could not print")
}
```

- `main` takes one parameter for its platform's host (`NativeHost`, `NodeHost`, or `WebHost`) and declares no type parameters (Section 10.3). Omitting the host fails with `entry-missing-host`.
- `main` returns `Result<(), Str>`.
- `.Ok(())` exits with status `0`. `.Err(msg)` prints `msg` to stderr and exits with status `1`.
- An entry body is the only place in a program that may construct a context (Section 11.3). Its bound host fields define the program's effect budget.

A build file's `outputs` selects which entry functions a binary exports, defaulting to `main` ([`crates/docs/src/docs/reference/build/build-files.md`](../reference/build/build-files.md)). Each platform fixes its entry signature. Only the CLI constructs a host, so move testable logic into functions taking a bounded `ctx` ([`crates/docs/src/docs/reference/build/testing.md`](../reference/build/testing.md)).

### 11.1 Standard library conventions

Standard library functions follow the three purity tiers in Section 10.5: pure functions take no context, deterministic functions bind only `Allocator`, and effectful functions bind other effects. Operations on a value live in its `impl` block with receiver first and context second (Section 10.7), so callers invoke them as methods without imports. Because Buri has no overloading, pure and allocating variants use distinct names (`splitOnce` is pure; `split` allocates). See [`crates/docs/src/docs/reference/standard-library.md`](../reference/standard-library.md) for the module map and run `buri docs <module>` for module APIs.

### 11.2 Tests

A **test source** is a module compiled into a test binary ([`crates/docs/src/docs/reference/build/testing.md`](../reference/build/testing.md)). Only test sources may contain `test` declarations or import test-only modules whose path includes a `testing` directory segment (Section 4.1.1). A test source may not export declarations, and no module may import one.

```buri repo=cli/tests/example role=test
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };
from "//lib/money" import { fromCents };

test "pads the cents place" {
    let ctx = context {
        Allocator: alloc(),
    };
    assert.equal(fromCents(1905).format(ctx), "$19.05");
}
```

- A test declaration has the form `test STRING Block`. It takes no parameters, returns nothing, and passes unless an assertion fails or it aborts.
- Test names must be unique within a module (`duplicate-test`), though separate files may reuse names.
- Tests construct contexts using `platform/effect/testing` constructors (`alloc()`, `stdout()`, `fs()`, `clock()`, and others). Each call returns a fresh double configured through immutable builder methods such as `clock().at(1000)` and `fs().files([...])`. See [`crates/docs/src/docs/reference/build/testing.md`](../reference/build/testing.md) for the full list of test doubles.
- `fs()` implements both `FileSystemRead` and `FileSystemWrite`. Bind one `let disk = fs();` value to both effects so reads see writes. Because effects are ordinary interfaces (Section 10.9), tests can also bind custom structs.

#### 11.2.1 `core/testing/assert`

`core/testing/assert` is a test-only module providing assertion functions. `assert` is a normal namespace import:

```buri role=test
from "core/testing/assert" import * as assert;
```

Value-checking assertions (`assert.equal`, `assert.isTrue`, `assert.contains`, `assert.length`, and others) return `()`. Unwrapping assertions (`assert.ok`, `assert.err`, `assert.some`) return the inner value so tests can consume must-use `Result` and `Option` values. See [`crates/docs/src/docs/reference/build/testing.md`](../reference/build/testing.md) for the full assertion reference.

```buri role=test
# from "core/fs" import * as fs;
# from "core/fs" import { FileSystemRead, FileSystemWrite };
# from "core/path" import * as path;
# from "core/testing/assert" import * as assert;
# from "platform/effect" import { Allocator };
# from "platform/effect/testing" import { alloc, fs };
#
test "reads the config it wrote" {
    let disk = fs();
    let ctx = context {
        Allocator: alloc(),
        FileSystemRead: disk,
        FileSystemWrite: disk,
    };
    let cfg = path.of(ctx, "cfg");
    assert.ok(fs.writeText(ctx, cfg, "port=8080")); // returns (), so a statement
    let text = assert.ok(fs.readText(ctx, cfg)); // returns Str, so a binding
    assert.equal(text, "port=8080");
}
```

- Assertion functions take no `ctx` because the test runner formats failure messages.
- A failed assertion stops only the current test and reports the file, line, and values.

Test sources allow **expression statements**: any expression of type `()` terminated by `;` may stand alone, including calls, `match`, `if`, and blocks.

```buri role=test
# from "core/testing/assert" import * as assert;
#
# struct Config(Int);
#
# fn loadConfig(): Result<Config, Str> {
#     .Ok(Config(8080))
# }
#
# test "statements" {
#     let total = 42;
#     let parsed: Option<Int> = .Some(42);
    assert.equal(total, 42); // statement: type is ()
    match (parsed) {
        // statement: every arm is ()
        .Some(n) => assert.equal(n, 42),
        .None => assert.equal(parsed, .Some(42)),
    }; // the `;` is what makes it a statement
    assert.ok(loadConfig()); // ERROR: has type `Config`, not `()`
# }
```

Must-use rules still apply (Section 5.7.1), because `Result` is never `()`. Every expression statement requires a trailing `;`, including `match` and block expressions.

### 11.3 Contexts

A `context` binds each provided effect to a value implementing it. Entries and tests use the same syntax.

Anonymous expression:

```buri
# from "core/fs" import { FileSystemRead };
# from "native" import { NativeHost };
# from "platform/effect" import { Allocator, Stdout };
#
# export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
        FileSystemRead: host.fs,
    };
#     .Ok(())
# }
```

Named declaration (shareable within a test file or exported from a test-only module):

```buri role=test name=sandbox
# from "core/fs" import { FileSystemRead };
# from "platform/effect" import {
#     Allocator, Clock, Environment, Network, Random, Stderr, Stdout,
# };
# from "platform/effect/testing" import {
#     alloc, clock, env, fs, net, rand, stderr, stdout,
# };
#
context Sandbox {
    Allocator: alloc(),
    Stdout: stdout(),
    Stderr: stderr(),
    FileSystemRead: fs(),
    Network: net(),
    Clock: clock(),
    Random: rand(),
    Environment: env(),
}
```

Call a named context (`Sandbox()`) to build a fresh instance each time, preventing tests from sharing mutable double state. Because each field expression runs independently, bind a shared `fs()` handle in a `context` expression when a test needs both `FileSystemRead` and `FileSystemWrite`. Named context declarations take no parameters.

Either form may start with a spread (`..Other()`) to copy bindings and override specific effects:

```buri role=test use=sandbox
# from "core/fs" import * as fs;
# from "core/fs" import { FileSystemRead };
# from "core/path" import * as path;
# from "core/testing/assert" import * as assert;
# from "platform/effect" import { Allocator };

# derive Equal, Show for ConfigError;
# enum ConfigError {
#     Unreadable,
#     PortOutOfRange,
# }

# fn loadConfig<C: Allocator + FileSystemRead>(
#     ctx: C,
#     at: Str,
# ): Result<Int, ConfigError> {
#     let text = fs
#         .readText(ctx, path.of(ctx, at))
#         .mapErr(fn(e) => ConfigError.Unreadable)?;
#     match (text.splitOnce("=")) {
#         .Some((_, port)) => {
#             match (port.toInt()) {
#                 .Some(n) => if (n > 65535) { .Err(.PortOutOfRange) } else { .Ok(n) },
#                 .None => .Err(.Unreadable),
#             }
#         },
#         .None => .Err(.Unreadable),
#     }
# }

context Fixture {
    ..Sandbox(),
    FileSystemRead: fs().files([("config.toml", "port=8080")]),
}

test "rejects a port above 65535" {
    let ctx = context {
        ..Fixture(),
        FileSystemRead: fs().files([("config.toml", "port=99999")]),
    };
    let e = assert.err(loadConfig(ctx, "config.toml"));
    assert.equal(e, ConfigError.PortOutOfRange);
}
```

A context declaration that references itself directly or indirectly fails with `circular-context`.

Where a context may be built:

| | `context` declaration | Constructing one |
|---|---|---|
| The module exporting `main` | yes | only inside an entry's body |
| A test source | yes | anywhere in the file |
| A test-only module (a `testing` path segment) | yes, and may be exported | anywhere in the file |
| Anywhere else | no | no |

Neither a `context` expression nor a named context call may appear inside a lambda, preventing closures from minting effects (Section 10.6).

Compiler checks:

- Each left-hand side names a declared effect, with no duplicates. Explicit bindings override spread bindings.
- Each right-hand side implements its bound effect nominally (Section 5.12.1).
- The resulting value satisfies the exact set of bound effects and no others.

The compiler synthesizes an anonymous type for each context. Contexts flow only into bounded `ctx` parameters, so programs never write a context type.

---
