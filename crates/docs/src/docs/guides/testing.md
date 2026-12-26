# Testing your code

Buri tests live beside the package they test and pass effect doubles through `ctx`.

See [`reference/build/testing.md`](../reference/build/testing.md) for `test` block fields, import rules, assertions, and the full list of doubles in `platform/effect/testing`.

## Declare the suite

Put test files in `test/` and list them in `BUILD.buri` (or run `buri gen`):

```textproto schema=build
library {
    sources: ["cents.buri", "parse.buri"]

    test {
        sources: ["test/cents.buri", "test/parse.buri"]
    }
}
```

`test` declarations are valid only in `test.sources` files, and the compiler builds them into a separate test binary.

## Your first test

```buri repo=cli/tests/example role=test
// lib/money/test/parse.buri

from "core/testing/assert" import * as assert;
from "//lib/money" import { fromCents, parse, ParseError };

test "parses dollars and cents" {
    assert.equal(assert.ok(parse("19.05")), fromCents(1905));
}

test "rejects text that is not a number" {
    assert.equal(assert.err(parse("nineteen")), ParseError.NotANumber {
        text: "nineteen",
    });
}
```

Run it:

```sh
buri test //lib/money
```

Each `test` takes no arguments and passes when all assertions succeed. A failing assertion stops only that test, and `--filter` matches test titles (which must be unique within a file).

Library tests import the package's public surface (`//lib/money`), never internal files. Binary tests import functions from `//cmd/server/main.buri` directly; keep logic out of `main` so tests can pass a `ctx`.

## Assertions

`core/testing/assert` provides statement assertions (such as `assert.equal` and `assert.contains`) and unwrapping assertions (`assert.ok`, `assert.err`, `assert.some`). See [`reference/build/testing.md`](../reference/build/testing.md) for the complete list.

Prefer specific assertions over `assert.isTrue` so failures print both compared values. Unwrapping assertions let a test read forward:

```buri repo=cli/tests/example role=test
# from "core/testing/assert" import * as assert;
# from "//lib/money" import { parse, ParseError };

test "the error says which text it choked on" {
    let e = assert.err(parse("nineteen"));
    assert.equal(e, ParseError.NotANumber { text: "nineteen" });
}
```

Compared types need `Equal`, and failure output formats values with `Show` (or field by field if `Show` is absent). `Result` remains must-use in tests.

## Contexts and test doubles

Pure functions like `parse` need no context. Effectful functions require a `context` block built with doubles from `platform/effect/testing` (available only in test and testing sources):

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

Each call to a double constructor (`fs()`, `net()`, `clock()`, `rand()`, `stdin()`, `stdout()`) creates an isolated instance with strict defaults. Configure doubles with builder methods, and inspect side effects afterward with `snapshot()`, `captured()`, or `calls()`:

```buri role=test
# from "core/fs" import * as fs;
from "core/fs" import { FileSystemRead, FileSystemWrite, Path };
from "core/path" import * as path;
# from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator, IoError };
from "platform/effect/testing" import { alloc, fs };

# fn archive<C: Allocator + FileSystemRead + FileSystemWrite>(
#     ctx: C,
#     at: Path,
# ): Result<(), IoError> {
#     match (at.withSuffix(ctx, ".bak")) {
#         .None => .Err(.NotFound),
#         .Some(backup) => {
#             match (fs.readText(ctx, at)) {
#                 .Err(e) => .Err(e),
#                 .Ok(body) => fs.writeText(ctx, backup, body),
#             }
#         },
#     }
# }

test "archiving leaves the original alone and writes the copy beside it" {
    // Bind one filesystem under both names so reads and writes share state.
    let disk = fs().files([("notes.txt", "hello")]);
    let ctx = context {
        Allocator: alloc(),
        FileSystemRead: disk,
        FileSystemWrite: disk,
    };
    assert.ok(archive(ctx, path.of(ctx, "notes.txt")));
    assert.equal(disk.snapshot(), [("notes.txt", "hello"), ("notes.txt.bak", "hello")]);
}

test "a read-only filesystem refuses the write, and nothing is written" {
    let disk = fs().files([("notes.txt", "hello")]);
    let refused = disk.readOnly();
    let ctx = context {
        Allocator: alloc(),
        FileSystemRead: refused,
        FileSystemWrite: refused,
    };
    assert.equal(assert.err(archive(ctx, path.of(ctx, "notes.txt"))), .ReadOnly);
    assert.equal(disk.snapshot(), [("notes.txt", "hello")]);
}
```

Bind one `fs()` value to both `FileSystemRead` and `FileSystemWrite` when a test reads and writes the same filesystem.

### Writing your own

Implement an effect on a struct to build a custom double:

```buri role=test
# from "core/net/http" import * as http;
# from "core/testing/assert" import * as assert;
# from "platform/effect" import { Allocator, NetError, Network, Request, Response };
# from "platform/effect/testing" import { alloc };

# fn status<C: Network>(ctx: C, url: Str): Result<Int, NetError> {
#     http.send(ctx, http.request(.Get, url)).map(fn(r) => r.status)
# }

struct StubNet {
    failing: Str,
}

impl Network for StubNet {
    fn fetch(self, request: Request): Result<Response, NetError> {
        if (request.url == self.failing) {
            .Err(.Timeout)
        } else {
            .Ok(http.status(200))
        }
    }
}

test "a timeout reaches the caller as an error" {
    let ctx = context {
        Allocator: alloc(),
        Network: StubNet { failing: "https://example.test/slow" },
    };
    assert.equal(
        assert.err(status(ctx, "https://example.test/slow")),
        NetError.Timeout,
    );
    assert.equal(assert.ok(status(ctx, "https://example.test/x")), 200);
}
```

Custom doubles answer from their fields; for `Network`, `net().respond(fn(request) => ...)` covers most cases.

## What breaks: fault plans

Attach `.faults([...])` to a double to inject specific call failures:

```buri role=test
# from "core/fs" import * as fs;
from "core/fs" import { FileSystemRead };
from "core/path" import * as path;
# from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc, fs, readFile };

test "a file that cannot be read is reported rather than skipped" {
    let disk = fs()
        .files([("config.toml", "name = \"demo\"")])
        .faults([readFile("config.toml").fails(.PermissionDenied)]);
    let ctx = context {
        Allocator: alloc(),
        FileSystemRead: disk,
    };
    let at = path.of(ctx, "config.toml");
    assert.equal(assert.err(fs.readText(ctx, at)), .PermissionDenied);
}
```

Match calls with `readFile(path)`, `writeFile(path, body)`, or `fetch(request)`. Use `fails(e)` to fail every match or `failsOnCall(n, e)` to fail the `n`th match. An unmatched fault fails the test.

## Ordering and replay

`tasks()` controls task execution order for `Tasks.parallel`: program order by default, `anyOrder()` to search for order bugs, `seed(n)` to replay a specific order, and `everyOrder()` to run all permutations. When `anyOrder()` fails, the report prints the replay seed:

```text
FAIL //lib/merge  test/merge.buri  "the merge does not depend on which read finished first"
  assert.equal failed
    actual:   .Configuration { name: "demo", token: "" }
    expected: .Configuration { name: "demo", token: "abc" }
  the tasks completed in the order 1, 0 — replay it with `tasks().seed(1)`
  --> lib/merge/test/merge.buri:19:5
```

Replace `anyOrder()` with the reported `seed(...)` to keep a deterministic regression test.

## Golden values and snapshots

Store expected data inline in the test file and compare it with `assert.equal`. Use `fs().files(...)` only when the code under test reads from the filesystem.

For UI visuals, `platform/effect/testing`'s `snapshot` compares rendered output against PNG goldens in `test/__snapshots__/` (`buri test --update` records them; see [user interfaces](user-interfaces.md#snapshots)).

## Shared fixtures

Share test helpers across packages by placing them in a `testing/` directory declared with a `testing { sources: [...] }` block:

```buri repo=cli/tests/example package=//lib/ledger role=testing
# from "core/fs" import { FileSystemRead };
# from "platform/effect" import { Allocator };
# from "platform/effect/testing" import { alloc, fs };

// lib/ledger/testing/fixtures.buri: inside //lib/ledger, so it can access internals.

from "//lib/ledger/entry.buri" import { Entry, entry };
from "//lib/money" import { fromCents, fromDollars };

/// A three-entry ledger, one of them zero, for anyone testing against ledgers.
export fn sample(): [Entry] {
    [
        entry("coffee", fromCents(450)),
        entry("refund", fromCents(0)),
        entry("books", fromDollars(32)),
    ]
}

/// A context whose filesystem already holds a ledger, for suites that would
/// otherwise write the same three lines.
export context WithLedger {
    Allocator: alloc(),
    FileSystemRead: fs().files([("ledger.log", "coffee\t$4.50\n")]),
}
```

Consuming suites add `//lib/ledger/testing` to `test.dependencies`. Named contexts bind `FileSystemRead` alone because each field evaluates separately; return a double from a function when callers need read-write access.

## Running

```sh
buri test //...                      every test in the repository
buri test //lib/money                one package's suites
buri test //lib/money --filter=pads  only tests whose title contains "pads"
buri test //... --watch              re-run on every save, until interrupted
buri test //... --coverage           count the branches the tests take
```

`--filter` matches test titles by substring and skips compiling unmatched suites. `--watch` re-runs when declared inputs change (run `buri gen` first for new files). `buri test` skips unchanged suites and exits `0` only when all tests pass. See [running tests](../reference/build/testing.md#running) for output details.

## Next

- [`buri docs cli test`](../reference/cli/test.md): CLI flags and watch behavior.
- [Effects and capabilities](./effects.md): confining code with effect bounds.
