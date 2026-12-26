# Test targets and the testing host

Tests live inside the target they test and reach only its public surface.

This page specifies the `test` block, import rules, `platform/effect/testing` doubles, and test execution. For a walkthrough, read [testing your code](../../guides/testing.md). For the `test` declaration and `context` syntax, read [`language/programs.md` §11.2 and §11.3](../../language/programs.md).

## The `test` block

```textproto schema=build
library {
    sources: ["cents.buri", "parse.buri"]

    test {
        sources: ["test/cents.buri", "test/parse.buri"]
    }
}
```

A file listed in `test.sources` is a test source. The compiler puts test sources in a test binary instead of the library.

- Only test sources may contain `test` declarations or import `platform/effect/testing`.
- A `test` declaration takes no parameters and returns `()`. A failing assertion ends only that test.
- Test titles must be unique within a file (`duplicate-test`). Separate files in the same suite may reuse a title because failures include the file and line.
- [`buri lint`](../cli/lint.md#what-it-reads) checks and fixes test sources with the same rules as library sources.

Import `core/testing/assert` under any alias (conventionally `import * as assert`):

| Function | Returns |
|---|---|
| `assert.equal`, `assert.notEqual`, `assert.isTrue`, `assert.isFalse`, `assert.contains`, `assert.isEmpty`, `assert.notEmpty`, `assert.length`, `assert.greaterThan`, `assert.greaterOrEqual`, `assert.lessThan`, `assert.lessOrEqual`, `assert.approximatelyEqual` | `()` |
| `assert.ok`, `assert.err`, `assert.some` | The unwrapped value |

Any expression of type `()` (such as a `match`, `if`, or block whose arms assert) can stand as a statement ending in `;`. `Result` remains must-use inside tests.

## What a test can reach

A test source may import:

| Allowed import | Example |
|---|---|
| The target under test | `//lib/money` for a library, or `//cmd/server/main.buri` for a binary |
| The target's `dependencies` | Libraries the target already depends on |
| The suite's `test.dependencies` | Fakes, fixtures, and matchers |
| `core/*` | Including `core/testing/assert` and `platform/effect/testing` |
| Test-only libraries | `//lib/ledger/testing` or `//lib/testing/fakes` declared in `test.dependencies` |

A test source may not:

- Import a library-internal module (such as `//lib/money/cents.buri`). Re-export needed symbols from `lib.buri`.
- Import another test source. Put shared helpers in a library listed in `test.dependencies`.
- Be imported by any other module, or `export` any declaration.

```
error: lib/money/test/cents.buri imports a library-internal module
  --> lib/money/test/cents.buri:3:6
   |
 3 | from "//lib/money/cents.buri" import { toCents };
   |      ^^^^^^^^^^^^^^^^^^^^^^^^
   |
   = tests reach their library the same way dependents do
   = import //lib/money, and re-export `toCents` from lib/money/lib.buri if it
     is part of the surface you meant to test
```

## Test-only libraries

Shared test helpers belong in a package whose path contains a `testing` segment, declared via a `testing { sources: [...] }` block. Consuming suites add that package (for example `//lib/ledger/testing`) to `test.dependencies`.

- `testing/lib.buri` defines the public surface of the test library, and `buri lint` reports unexported symbols as `dead-code`.
- Only modules under a `testing` path segment may export a `context` declaration ([`language/programs.md` §11.3](../../language/programs.md)).
- See [`libraries.md`](./libraries.md#the-testing-surface) for what test-only libraries may import.

## Testing a binary

A binary's test sources import its entry file directly (`//cmd/server/main.buri`) and see everything `main.buri` exports. No other package may import `main.buri`.

You cannot call `main` from a test because only the CLI constructs its platform host ([`language/programs.md` §11](../../language/programs.md)). Move testable logic into functions that take a bounded `ctx`, and call those functions with test doubles.

## The runner's context

`platform/effect/testing` exports one constructor function per effect. Calling a constructor returns a fresh, isolated double for that test.

| Member | Effect | Behavior in a test |
|---|---|---|
| `alloc()` | `Allocator` | Real per-test arena reclaimed after the test |
| `stdout()`, `stderr()` | `Stdout`, `Stderr` | Captured in memory; read back with `captured()` |
| `stdin()` | `Stdin` | Starts at EOF |
| `fs()` | `FileSystemRead`, `FileSystemWrite` | Empty in-memory filesystem discarded after the test |
| `net()` | `Network` | Refuses every request with `.Refused` until configured with `respond` |
| `clock()` | `Clock` | Starts at zero; `sleepMilliseconds` advances it without sleeping |
| `rand()` | `Random` | Seeded random generator starting at seed `0` |
| `entropy()` | `Entropy` | Deterministic generator starting at seed `0`, matching `rand()` |
| `env()` | `Environment` | Empty variables and arguments |
| `proc()` | `Process` | Absorbs `exitWith` and returns `()` so the test continues |
| `tasks()` | `Tasks` | Runs tasks sequentially in program order by default |
| `sockets()` | `Sockets` | In-memory sockets minted with `open()`; records pushed messages |
| `spawn()` | `Spawn` | Refuses every command until configured |
| `tcp()` | `Tcp` | Empty scripted TCP double |
| `headless()` | `Ui` | Reactive graph with no DOM and a virtual clock advanced by `elapse(millis)` |
| `observer()` | `Watch` | Reads the reactive graph outside a computation |
| `address(ctx, at)` | `Location` | Signal starting at `at` with no history |

Builder methods return a new handle and leave the receiver unchanged:

| Builder | Returns |
|---|---|
| `clock().at(1000)` | Clock set to `1000` |
| `rand().seed(7)` | Generator at seed `7` |
| `entropy().seed(7)` | Deterministic entropy at seed `7` (same byte sequence as `rand().seed(7)`) |
| `env().variables([(Str, Str)])` | Environment with those variables, preserving arguments |
| `env().withArguments([Str])` | Environment with those arguments, preserving variables |
| `stdin().lines([Str])` | Stream of lines followed by EOF |
| `stdin().bytes([U8])` | Stream of bytes followed by EOF |
| `fs().files([(Str, Str)])` | Filesystem with those text files added |
| `fs().filesBytes([(Str, [U8])])` | Filesystem with those binary fixtures added |
| `fs().readOnly()` | View over the same filesystem whose writes fail with `.ReadOnly` |
| `net().respond(fn(Request) => Result<Response, NetError>)` | Network handled by that function |
| `tasks().anyOrder()`, `.everyOrder()`, `.seed(n)` | Scheduler with the requested completion ordering |

Notes on specific doubles:

- `fs()` implements both `FileSystemRead` and `FileSystemWrite`. Bind one handle to both fields (`let disk = fs(); ... FileSystemRead: disk, FileSystemWrite: disk`) to share state. A named `context` declaration can bind only one half because its bindings cannot share a `let`.
- `stdin().lines(...)` and `stdin().bytes(...)` replace each other; the last call wins. Reading lines from a byte stream returns `.None`.
- `fs().files(...)` and `fs().filesBytes(...)` compose in any order.
- `fs().readOnly()` wraps the same underlying store, so writes through the original handle remain visible. Use a hand-written `ReadOnly<C>` wrapper when attenuating a custom `FileSystemWrite`.
- `Environment` reads arguments via `args(self): [Str]`.
- `sockets()` has no builder; mint handles with `sockets().open()`.
- Calling a named `context` constructs fresh doubles on every call.

### Reading the environment back

Inspect captured output and filesystem state directly on the handle without needing an effect bound:

| Read-back | Returns |
|---|---|
| `stdout.captured()`, `stderr.captured()` | Captured stream output |
| `fs.read(path)` | `Result<Str, IoError>` for `path` |
| `fs.snapshot()` | `[(Str, Str)]` of all text files sorted by path (omits empty directories) |
| `fs.calls()` | `[FsCall]` recorded in completion order |

`proc()` has no read-back method because `exitWith` simply returns `()`.

### A network that answers

`net()` refuses all requests until you attach a handler with `respond`:

```buri role=test
from "core/net/http" import * as http;
# from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator, NetError, Network, Request };
from "platform/effect/testing" import { alloc, net };

# fn load<C: Network>(ctx: C, request: Request): Result<Int, NetError> {
#     http.send(ctx, request).map(fn(r) => r.status)
# }

test "a request nobody arranged for is refused rather than answered" {
    let ctx = context {
        Allocator: alloc(),
        Network: net(),
    };
    let asked = load(ctx, http.request(.Get, "https://example.test/a"));
    assert.equal(assert.err(asked), NetError.Refused);
}

test "the responder decides on the method and on a header" {
    let ctx = context {
        Allocator: alloc(),
    };
    let page = http.text(ctx, "Ledger");
    let server = net().respond(fn(request) => {
        let authorized = request.header("authorization") == .Some("Bearer t0ken");
        match ((request.method, authorized)) {
            (.Get, true) => .Ok(page),
            (_method, true) => .Ok(http.status(405)),
            (_any, false) => .Ok(http.status(401)),
        }
    });
    let live = context {
        Allocator: alloc(),
        Network: server,
    };
    let signed = http
        .request(.Get, "https://example.test/a")
        .withHeader(live, "authorization", "Bearer t0ken");
    assert.equal(assert.ok(load(live, signed)), 200);
    assert.equal(assert.ok(load(live, signed.withMethod(.Post))), 405);
    assert.equal(
        assert.ok(load(live, http.request(.Get, "https://example.test/a"))),
        401,
    );
}
```

- A responder lambda cannot capture an effect-carrying `ctx` ([`language/effects.md` §10.6](../../language/effects.md)). Build allocating responses like `http.text(ctx, ...)` before the lambda and capture them, or use non-allocating helpers like `http.status(404)`.
- Return `.Err(.Timeout)` or `.Err(.Transport(...))` to simulate transport errors.
- `respond` replaces any previous responder on a new handle. Match on `request.path()` to route multiple URLs.
- To fake an effect the runner does not provide, implement it on a plain immutable struct ([`language/effects.md` §10.9](../../language/effects.md), [worked example](../../guides/testing.md#writing-your-own)).

### What the code under test asked for

`TestFileSystem`, `TestNetwork`, `TestStdin`, and `Sockets` record calls in completion order:

| Log | Returns |
|---|---|
| `fs().calls()` | `[FsCall]` for all twelve `FileSystemRead` and `FileSystemWrite` methods |
| `net().calls()` | `[NetCall]` with method, URL, headers, and body |
| `stdin().calls()` | `[StdinCall]` for `readLine` and `readBytes` |
| `sockets().sent()` | `[(Socket, Message)]` oldest first |

Construct expected call values with functions from `platform/effect/testing` such as `readFile(path)`, `writeFile(path, body)`, `renameFile(source, destination)`, `fetch(request)`, and `readBytes(n)`. All call records derive `Equal` and `Show`, and paths are plain `Str` values.

```buri role=test
# from "core/fs" import * as fs;
from "core/fs" import { FileSystemRead };
from "core/net/http" import * as http;
from "core/path" import * as path;
# from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator, NetError, Network, Response };
from "platform/effect/testing" import { alloc, fetch, fs, net, readFile };

# fn cached<C: Allocator + FileSystemRead + Network>(
#     ctx: C,
#     url: Str,
# ): Result<Response, NetError> {
#     match (fs.readText(ctx, path.of(ctx, "cache"))) {
#         .Ok(_body) => .Ok(http.status(200)),
#         .Err(_e) => http.get(ctx, url),
#     }
# }

test "a miss consults the cache once and then goes upstream" {
    let files = fs();
    let upstream = net().respond(fn(_request) => .Ok(http.status(200)));
    let ctx = context {
        Allocator: alloc(),
        FileSystemRead: files,
        Network: upstream,
    };
    let _ = assert.ok(cached(ctx, "https://example.test/thing"));
    assert.equal(files.calls(), [readFile("cache")]);
    assert.equal(upstream.calls(), [
        fetch(http.request(.Get, "https://example.test/thing")),
    ]);
}

test "a hit never reaches the network at all" {
    let files = fs().files([("cache", "hit")]);
    let upstream = net();
    let ctx = context {
        Allocator: alloc(),
        FileSystemRead: files,
        Network: upstream,
    };
    let _ = assert.ok(cached(ctx, "https://example.test/thing"));
    assert.equal(upstream.calls(), []);
}
```

- Failed calls appear in `calls()`.
- Read-back methods (`read`, `snapshot`, `captured`, `calls`) do not appear in `calls()`.
- Each builder returns a new handle with its own log.
- `writeFileBytes("b", [104, 105])` records its body as text (`"hi"`).

### What breaks: the fault plan

Attach fault plans with `faults([...])` using any call constructor plus `fails(err)` (fails every matching call) or `failsOnCall(n, err)` (fails the 1-indexed `n`th matching call).

```buri role=test
# from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite, Path };
from "core/path" import * as path;
# from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator, IoError };
from "platform/effect/testing" import { alloc, appendFile, fs };

# fn commit<C: Allocator + FileSystemWrite>(
#     ctx: C,
#     at: Path,
#     entries: [[U8]],
#     i: Int,
# ): Result<(), IoError> {
#     match (entries.get(i)) {
#         .None => .Ok(()),
#         .Some(entry) => {
#             match (fs.append(ctx, at, entry)) {
#                 .Err(e) => .Err(e),
#                 .Ok(_written) => commit(ctx, at, entries, i + 1),
#             }
#         },
#     }
# }

test "the third append fails and nothing after it is written" {
    // `commit` writes and never reads, so the context binds `FileSystemWrite` alone —
    // and the read-back below needs no effect at all.
    let wal = fs().faults([
        appendFile("wal", [99]).failsOnCall(1, .Other("disk full")),
    ]);
    let ctx = context {
        Allocator: alloc(),
        FileSystemWrite: wal,
    };
    let at = path.of(ctx, "wal");
    assert.equal(
        assert.err(commit(ctx, at, [[97], [98], [99]], 0)),
        .Other("disk full"),
    );
    assert.equal(assert.ok(wal.read("wal")), "ab");
}
```

- A faulted call does not mutate the double, returns the configured error value, and still appears in `calls()`.
- `faults` returns a new handle sharing the same files and replaces any prior fault plan.
- Any planned fault that never fires fails the test:

```text
FAIL //lib/journal  test/journal.buri  "a fault whose call never happens fails the test"
  a fault was planned and never happened: readFile("log") fails .NotFound
```

Fault plans fail individual calls. Keep each effectful step to a single call so tests can target every boundary ([see the guide](../../guides/testing.md#what-breaks-fault-plans)). The primary isolation guarantee comes from the effect bounds on `ctx` ([`language/effects.md` §10](../../language/effects.md)) and language-enforced hermeticity ([`hermeticity.md`](./hermeticity.md)).

### The order the work happens in

`Tasks.parallel` returns results in input order, while execution order can vary. `tasks()` controls completion order for both `tasks.parallel` and `tasks.spawn`:

| Builder | Behavior |
|---|---|
| `tasks()` | Runs tasks sequentially in program order |
| `tasks().anyOrder()` | Runs one deterministic order derived from the suite's action key |
| `tasks().seed(n)` | Runs permutation `n` (0-indexed, wrapping modulo `n!`) |
| `tasks().everyOrder()` | Re-runs the entire `test` body once per permutation (up to 6 tasks / 720 runs) |
| `tasks().faults([TaskFault])` | Terminates the test when a named task runs |

Each task runs to completion before the next starts, and `calls()` records completion order:

```buri repo=cli/tests/example role=test
# from "core/tasks" import * as tasks;
# from "core/testing/assert" import * as assert;
# from "platform/effect" import { Allocator, Tasks };
# from "platform/effect/testing" import { alloc, task, tasks };

# fn doubled<C: Allocator + Tasks>(ctx: C, items: [Int]): [Int] {
#     tasks.parallel(ctx, items, fn(_c, _i, item) => item * 2)
# }

test "the answer does not depend on the order the work finished in" {
    // `seed(5)` is the last of the six orders of three tasks — the reverse of
    // program order. Named rather than reached through `anyOrder()`, because a
    // block that asserts on the order has to name the order it means.
    let scheduler = tasks().seed(5);
    let ctx = context {
        Allocator: alloc(),
        Tasks: scheduler,
    };
    // The items' order, whatever order the work ran in.
    assert.equal(doubled(ctx, [1, 2, 3]), [2, 4, 6]);
    // And the order it ran in, which is the thing this double chose.
    assert.equal(scheduler.calls(), [task(2), task(1), task(0)]);
}
```

- `seed(0)` is program order and `seed(n! - 1)` is reverse order. `everyOrder()` run `k` matches `seed(k - 1)`.
- Use `anyOrder()` to explore an order and `seed(n)` to pin a failing order in a regression test.
- Under `everyOrder()`, each run constructs fresh doubles; `runs()` returns the 1-indexed run count, `orders()` returns the total permutations, and the first failure stops the loop.
- `task(k).fails(why)` and `task(k).failsOnCall(n, why)` end the test when reached, leaving later tasks unstarted. An unreached task fault fails the test.

### A socket with no server

Use `sockets()` to test WebSocket push logic without a listener:

| Member | Returns |
|---|---|
| `sockets().open()` | A new open `Socket` owned by this double |
| `sockets().sent()` | `[(Socket, Message)]` oldest first |
| `sockets().isOpen(socket)` | Whether `socket` is still open on this double |

```buri role=test
# from "core/net/server" import { Message, Socket };
# from "core/testing/assert" import * as assert;
# from "platform/effect" import { Sockets };
# from "platform/effect/testing" import { sockets };

# fn broadcast<C: Sockets>(ctx: C, room: [Socket], said: Message): () {
#     room.foldCtx(ctx, fn(c, _sofar, socket) => socket.send(c, said), ())
# }

test "everybody in the room hears it" {
    let wire = sockets();
    let ctx = context {
        Sockets: wire,
    };
    let first = wire.open();
    let second = wire.open();
    let _said = broadcast(ctx, [first, second], .Text("hello"));
    // The socket that did not publish heard it, which is the whole of what a
    // broadcast is — and there is no listener, no port and no client here.
    assert.equal(wire.sent(), [
        (first, Message.Text("hello")),
        (second, Message.Text("hello")),
    ]);
}
```

Messages sent to a closed socket, an invented handle, or a socket from another `sockets()` double are silently dropped. `sockets()` handles outbound pushes only; incoming reads belong to `Listen`.

## Test data and golden files

Define file fixtures inline with `fs().files([...])` or `fs().filesBytes([...])`, and store expected golden values directly in test source.

## Running

Suites compile and run as native host binaries by default. A suite runs on JavaScript when requested by `test { backends }`, `--output=js`, or when the toolchain lacks a native backend (`buri docs cli test`). Both backends must produce identical results ([`tags.md`](./tags.md#tags-and-tests)).

The toolchain links tag-compatible native suites into shared binaries ([`tags.md`](./tags.md#one-binary-for-several-suites)), runs suites in parallel up to `--jobs=<n>` (defaulting to one per core, capped at one build per 8 GB of RAM), and prints reports in label order. Suites writing snapshots into the same `test/__snapshots__/` directory never run concurrently.

Failures print the target, file, test title, and location, followed by the summary on stdout:

```
FAIL //lib/money  test/cents.buri  "pads the cents place"
  assert.equal failed
    actual:   "$19.5"
    expected: "$19.05"
  --> lib/money/test/cents.buri:8:3

12 passed, 1 failed, 0 skipped (0.4s, 11 cached)
```

Compile failures and runtime crashes add non-zero clauses to the summary (`failed to compile` before `failed to run`), after flushing diagnostics to stderr:

```
0 passed, 0 failed, 0 skipped, 1 failed to compile (0.0s)
```

```
0 passed, 0 failed, 0 skipped, 1 failed to run (0.0s)
```

If a native binary dies from a signal, the runner blames the first unfinished test (or the suite if all tests finished or the binary failed to start) and reports the signal or loader error.

Tests are cached build actions:

- Comment, doc-comment, and whitespace edits keep cached verdicts while updating reported line numbers.
- Token edits re-run only tests that reach the changed code. Suites with `timeout_seconds` or snapshots re-run all tests.
- Failing tests always re-run, reusing their cached build (`cached build` in `--explain`) until source tokens change.
- Because tests have no mutable global state or ambient I/O, the runner may shard and reorder tests freely.
