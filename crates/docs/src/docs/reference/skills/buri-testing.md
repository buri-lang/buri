---
name: buri-testing
description: Use when writing, running, or debugging Buri tests, assertions, test contexts, doubles, fakes, and buri test flags.
---

# Buri: writing and running tests

Tests belong to the target they test and access only its public surface. See `buri docs build/testing`, `buri docs guides/testing`, and `buri docs cli test` for full details.

## Declaring a suite

```textproto schema=build
library {
    sources: ["cents.buri"]

    test {
        sources: ["test/cents.buri", "test/parse.buri"]
        dependencies: ["//lib/ledger/testing"]
        timeout_seconds: 30
        backends: [NATIVE, JS]
    }
}
```

Only files listed in `test.sources` may contain `test` declarations or import test-only modules. `buri gen` maintains `test.sources`.

## Writing tests and assertions

```buri repo=cli/tests/example role=test
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };
from "//lib/money" import { fromCents, fromDollars };

test "pads the cents place" {
    let ctx = context {
        Allocator: alloc(),
    };
    assert.equal(fromCents(1905).format(ctx), "$19.05");
}

test "addition composes" {
    assert.equal(fromDollars(19).add(fromCents(499)), fromCents(2399));
}
```

- Test titles must be unique within a file (`duplicate-test`). Pure assertions need no context.
- If `assert.equal` fails with `missing-impl`, add `derive Equal, Show for ThatType;` in the type's defining module.

| Assertion | Meaning |
|---|---|
| `assert.equal(a, b)` / `assert.notEqual(a, b)` | Compares with `Equal`; formats failures with `Show` |
| `assert.isTrue(b)` / `assert.isFalse(b)` | Checks a `Bool` |
| `assert.contains(xs, x)`, `assert.isEmpty(xs)` / `assert.notEmpty(xs)`, `assert.length(xs, n)` | Checks list contents and length |
| `assert.greaterThan(a, b)` / `assert.greaterOrEqual` / `assert.lessThan` / `assert.lessOrEqual`, `assert.approximatelyEqual(a, b, tolerance)` | Compares `Ordered` values or `Float` within tolerance |
| `assert.ok(r)` / `assert.err(r)` | Unwraps `.Ok` or `.Err` and returns the inner value |
| `assert.some(o)` / `assert.none(o)` | Checks `.Some` (returns inner value) or `.None` |

Use the narrowest assertion for clear failure output. `assert.ok`, `assert.err`, and `assert.some` return the unwrapped value (satisfying must-use `Result`). The rest return `()` and work as standalone statements in test sources.

## Test doubles and contexts

`platform/effect/testing` provides fresh test doubles for test sources. Call each constructor to create an isolated double.

| Constructor | Effect | Default behavior |
|---|---|---|
| `alloc()` | `Allocator` | Real per-test arena reclaimed after the test |
| `stdout()`, `stderr()` | `Stdout`, `Stderr` | Captured silently; inspect with `captured()` |
| `stdin()` | `Stdin` | Immediate EOF |
| `fs()` | `FileSystemRead`, `FileSystemWrite` | Empty in-memory filesystem; bind one instance to both effects to read what you write |
| `net()` | `Network` | Refuses requests until configured with `respond` |
| `clock()` | `Clock` | Starts at zero; `sleepMilliseconds` advances without sleeping |
| `rand()` | `Random` | Seeded at zero for reproducible runs |
| `env()` | `Environment` | Empty variables and arguments |
| `proc()` | `Process` | Absorbs exit status |
| `tasks()` | `Tasks` | Runs tasks sequentially in program order |

Builder methods return a new handle without mutating the original: `clock().at(n)`, `rand().seed(n)`, `fs().readOnly()`, `tasks().anyOrder()`, `env().variables([...]).withArguments([...])`, `stdin().lines(...)` / `.bytes(...)`, `fs().files(...)` / `.filesBytes(...)`, `net().respond(fn(req) => ...)`, and `faults([...])` (an unused fault fails the test). Inspect state with `captured()`, `fs().read(p)`, `fs().snapshot()`, and `calls()`.

```buri role=test use=skill-tests
context Fixture {
    Allocator: alloc(),
    Environment: env().variables([("LEDGER_LOG", "custom.log")]).withArguments(["-v"]),
}

test "reads the config it wrote" {
    let disk = memory();
    let ctx = context {
        Allocator: alloc(),
        FileSystemRead: disk,
        FileSystemWrite: disk,
    };
    let cfg = path.of(ctx, "cfg");
    assert.ok(fs.writeText(ctx, cfg, "port=8080"));
    assert.equal(assert.ok(fs.readText(ctx, cfg)), "port=8080");
}

test "reads the log path from the environment" {
    let ctx = Fixture();
    assert.equal(logPath(ctx), "custom.log");
}

test "falls back when the variable is unset" {
    let ctx = context {
        ..Fixture(),
        Environment: env(),
    };
    assert.equal(logPath(ctx), "ledger.log");
}
```

Calling `Fixture()` builds a fresh context per test. To fake an effect directly, implement the effect interface on a plain struct (`buri docs guides/testing#writing-your-own`). For golden files, populate an in-memory filesystem with `fs().files([...])` or assert directly on the expected value.

## Reachability, `main`, and shared fixtures

- Test sources may import the target (`//lib/money` or `//cmd/server/main.buri`), target `dependencies`, `test.dependencies`, `core/*`, and test-only paths. They cannot import library-internal modules (`test-internal-import`) or other test files, and cannot `export`.
- You cannot call `main` directly in a test because only the CLI constructs a platform host. Move logic into an exported helper taking bounded `ctx`:

```buri use=skills
export fn run<C: Allocator + FileSystemWrite>(ctx: C, at: Path): Result<(), Str> {
    fs.writeText(ctx, at, "started\n").mapErr(fn(e) => "could not write the ledger log")
}
```

```buri role=test use=skill-tests
test "run fails cleanly when the log is unwritable" {
    let ctx = context {
        Allocator: alloc(),
        FileSystemWrite: memory().readOnly(),
    };
    let msg = assert.err(run(ctx, path.of(ctx, "ledger.log")));
    assert.isTrue(msg.contains("ledger"));
}
```

- Put helpers shared across suites in a library's `testing { sources: [...] }` block (rooted at `testing/lib.buri`). It can import library internals, never links into production, and consumers add it to `test.dependencies`.

## Running tests

```
buri test //...                      # run all tests in the repository
buri test //lib/money                # run one package's suites
buri test //lib/money --filter=pads  # substring match on test names
buri test //... --output=js          # run unpinned suites on JS
buri test //... --watch              # rerun on declared input changes
buri test //... --explain            # show cache hit or execution per action
buri test //... --coverage           # branch coverage and .buri/coverage/lcov.info
buri test //... --coverage=mcdc      # add MC/DC coverage
```

`buri test` exits `0` when all tests pass and `1` otherwise. Unchanged suites stay cached, and suites run natively unless configured with `test { backends: [JS] }` or `--output=js`.

## State-machine checking and test lints

- Import `core/testing/statemachine` for bounded state-space exploration (`explore`, `run`, `exploreExhaustive`, `runExhaustive`, `exploreActions`, `runActions`, `exploreReduced`/`runReduced` with `Symmetry` and `PartialOrder`, `exploreParallel`/`runParallel` with `ParallelSpec` and `parallelTasks()`), liveness under weak and strong fairness (`exploreLiveness`, `runLiveness` with `LivenessSpec`, `Fairness`, `Liveness`), and trace conformance (`assertTraceConforms`, `replayTrace`, `checkTrace`).
- Import `core/testing/relation` to enumerate bounded binary relations under cardinality and membership constraints (`findWitness`, `checkAll`, `assertAll`) and seed `core/testing/statemachine` from every generated configuration (`exploreModels`, `assertExploreModels`).
- Test-specific diagnostics: `empty-test-suite`, `test-title-newline`, `test-timeout`, `test-run-unavailable`, and `test-missing-assertion` (no reachable assertion, snapshot, fault plan, or `statemachine.explore` / `exploreExhaustive` / `exploreActions` / `exploreLiveness` / `exploreReduced` / `exploreParallel` / `assertTraceConforms` / `replayTrace` / `relation.assertAll`).
