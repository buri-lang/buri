## What it does

Builds each selected target with its `test.sources` and runs all `test` declarations in parallel. Suites print in label order, and tests within a suite run in parallel by default. A `--filter` matching no test names exits `1`.

`--jobs` caps concurrent suites:

```sh
buri test --jobs=2
```

The default matches CPU cores while bounding active builds to half of machine memory. Override the memory budget with `BURI_TEST_MEMORY_BYTES`. Suites with unchanged code (ignoring comments and whitespace) report as cached, along with individual tests in an edited suite that the edit cannot reach. `--force` re-runs every suite while reusing cached builds:

```sh
buri test --force
```

## While it runs

In a terminal, a status block below the results shows active builds, links, generators, and suites (oldest first, highlighted yellow after 30 seconds):

```text
[Building 41/52 · Testing 18/30 · 1 failed]
  test   //libs/sim ......................... 01:32
  gen    proto → //lib/conformance .......... 00:01
  … and 3 more
```

When stderr is not a terminal, active tasks log once per minute:

```text
still running: test //libs/sim (2:00)
```

`--explain` and `--watch` omit the live status block.

## Every test

`--verbose` prints build times, per-test verdicts, and durations:

```sh
buri test //... --verbose
```

```text
//apps/web  js  2 tests  48.2 ms  built in 310.4 ms
  ok    page.buri  the title renders       31.0 ms
  ok    page.buri  a click opens the menu  17.2 ms
//lib/money  native  3 tests  12.4 ms  built in 1.8 s
  ok    cents.buri  adding cents carries into dollars        0.8 ms
  FAIL  cents.buri  formatting pads the cents to two digits  1.1 ms
  ok    rates.buri  a rate table is sorted by currency       10.5 ms
//lib/shapes  native  2 tests  cached  412 µs  built with others
  ok    shapes.buri  a square has four equal sides  250 µs
  ok    shapes.buri  an empty shape has no area     162 µs
shared build  95.3 ms

FAIL //lib/money  test/cents.buri  "formatting pads the cents to two digits"
  assert.equal failed
    actual:   "1.5"
    expected: "1.05"
  --> lib/money/test/cents.buri:10:5

6 passed, 1 failed, 0 skipped (0.4s, 2 cached)
```

Suite durations sum individual test times, which can exceed wall-clock time under parallel execution. `shared build` reports work shared across suites, such as loading the standard library or linking combined native test binaries. Cached suites display their cached timings and omit `shared build`. Tests excluded by `--filter` appear as `skip`.

## Lint findings

When `REPO.buri` sets `lint { check_during_build: true }`, `buri test` runs [`buri lint`](./lint.md) on tested targets alongside test results. Setting `fail_on_finding: true` turns findings into test failures. Rules disabled in [`rules`](../build/repo-config.md#rules) are skipped and listed in the summary. See [`repo-config.md`](../build/repo-config.md#lint).

## Backends

Suites run natively in debug mode by default, or on the backends named in `test { backends }`. Pass `--output=native` or `--output=js` to select one backend for a single run.

Missing native toolchains or `--release` builds without LLVM fail with `test-run-unavailable` instead of falling back to JavaScript. Programs using an unsupported native intrinsic fail with an error naming the intrinsic and backend. Suites targeting `backends: [JS]` cannot call `snapshot`.

## Snapshots

`platform/effect/testing`'s `snapshot` compares rendered UI against PNG goldens in `test/__snapshots__/`. Mismatches fail the test and write `<name>.diff.png` next to the golden.

The first test to use a snapshot name claims that golden. A later test may reuse the name only if it paints the same image, with or without `--update`; painting a different image fails:

```text
the snapshot "card" was already taken by lib/cardlib/test/card.buri "the card"
```

Pass `--update` to record painted images as new or updated goldens and clear stale diffs:

```sh
buri test //lib/cardlib --update
```

Invalid snapshot paths outside the package still fail under `--update`. See the [user interfaces guide](../../guides/user-interfaces.md#snapshots) for painter behavior.

## Coverage

`--coverage` (or `--coverage=branch`) tracks branch execution across repository sources and writes `.buri/coverage/lcov.info`:

```sh
buri test //... --coverage
```

```text
3 passed, 0 failed, 0 skipped (0.4s)

branch coverage
  lib/shapes/shapes.buri  3/5   60.0%
  total                   3/5   60.0%
lcov: .buri/coverage/lcov.info
```

Tracked decisions include `if`/`else`, `match` arms, pattern guards, `&&`/`||` short-circuiting, `?` early returns, and branching standard library helpers such as `withDefault` or `filter`.

```buri
export fn orZero(n: Option<Int>): Int {
    // Fully covered once a test passes `.None` too.
    n.withDefault(0)
}
```

Counts aggregate across suites and backends for repository sources only, excluding test files, standard library code, platforms, and derived code. The `lcov.info` file records `BRDA` entries per branch and `DA` entries per line.

### MC/DC

`--coverage=mcdc` adds Modified Condition/Decision Coverage. It verifies that each condition in a decision (`&&`, `||`, `!`, `if`, `match`, `?`, integer `/` or `%`, `core/bits` shifts, and branching helpers) independently affects the outcome:

```sh
buri test //... --coverage=mcdc
```

```text
mc/dc coverage       branches   conditions    decisions
  lib/m/m.buri  16/26   61.5%  4/7   57.1%  1/3   33.3%
  total         16/26   61.5%  4/7   57.1%  1/3   33.3%
```

MC/DC writes `MCDC` records to `.buri/coverage/lcov.info`. It also tracks:

- Each generic function instantiation separately.
- Runtime-checked integer divisions, remainders, and `core/bits` shifts, excluding nonzero constant divisors, in-bounds constant shifts, and masked shift counts (such as `bits.shiftLeft(1, n & 63)`).
- `derive` operations called from your code.

Coverage runs build instrumented binaries, bypass cached verdicts, and cannot be combined with `--watch`.

## Watching

`--watch` re-runs the command whenever any declared input changes, polling every 150 ms and coalescing bursts of saves:

```text
── 14:02:31Z  run 7  lib/money/cents.buri ──────────────────────
```

Watched inputs include target entry points, `sources`, `testing/` sources, generator inputs/schemas/tools, test `sources`, all `BUILD.buri` files, and `REPO.buri`. The loop also lists each selected package's directory every sweep to catch files added or removed for `unused-source`. New source files are watched once added to a `BUILD.buri` (for example via `buri gen`).

`--watch` never clears the screen and stays silent on no-op runs unless `--explain` is passed. Parse or build errors keep the watch loop running until fixed. `--watch` rejects `--force` and requires a terminal on stdout (unlike [`buri run`](./run.md), which serves a page). Interrupting once finishes the active run and exits with `128 + signal`. Interrupting twice exits immediately.

## Mutations

`--mutations=<path>` runs named edits from a JSON manifest in isolated copies of
the repository and checks that the intended test or proof obligation catches each
one:

```sh
buri test --mutations=mutations.json --format=json
```

```json
{
  "timeout_secs": 30,
  "mutations": [
    {
      "name": "increment-past-max",
      "file": "lib/counter/lib.buri",
      "find": "if (c.value < c.max) { c.value + 1 } else { c.max }",
      "replace": "c.value + 1",
      "kind": "test",
      "target": "//lib/counter",
      "expected": "range invariant"
    }
  ]
}
```

The unchanged baseline runs first; if it fails, the run stops before applying any
mutation. Each mutation copies the repository into a temporary directory, leaving
the working tree untouched, and classifies its result as `detected`, `survived`,
`invalid_edit`, `unrelated_failure`, `compiler_crash`, or `timeout`. Detected
mutations retain their counterexample or failed proof obligation. Exit status is
`1` when the baseline fails or any required mutation ends in a status other than
`detected`. Pass `--mutation-report=<path>` to write the JSON summary to a file.
