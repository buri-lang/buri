## What it does

Builds the targets you name together with their `test.sources`, runs every
`test` declaration in them, and reports one line per failure and a summary.

A test builds its own context, so a suite decides for itself what the code under
test may do. That is the whole mocking story: a test double is a struct with
methods, bound in a context the way `main` binds the platform's implementations.

Exit status is `0` when every test passed and `1` when any did not, so you can
use `buri test` directly as a gate. A `--filter` that no test name contains
also exits `1`, since nothing ran.

Suites build and run side by side, and print in label order. A suite's own tests
run side by side too, even when you name only that suite. `--jobs` caps how many
run at once:

```sh
buri test --jobs=2
```

The default is one per core. Builds in flight stay within half the machine's
memory, each budgeted by how much source it compiles, but a suite that has
finished building runs beside the others whatever the memory. Set
`BURI_TEST_MEMORY_BYTES` to budget against a different amount of memory. A suite
whose code is unchanged, comments and whitespace aside, reports as cached, and
so does each test of an edited suite that the edit can't reach. `--force` runs
every suite again, and still takes the builds from the cache:

```sh
buri test --force
```

## While it runs

When standard error is a terminal, a block below the results shows what's
running and for how long:

```text
[Building 41/52 · Testing 18/30 · 1 failed]
  test   //libs/sim ......................... 01:32
  gen    proto → //lib/conformance .......... 00:01
  … and 3 more
```

Each row is a build, a link, a generator or a suite's tests, oldest first. A
row turns yellow at 30 seconds, unless colour is off. Results print above the
block as they always do, and the block is gone once the run ends.

Anywhere else, such as a pipe or a CI log, the output is the same as without a
terminal, plus a line a minute for anything still running:

```text
still running: test //libs/sim (2:00)
```

`--explain` and `--watch` show no block.

## Every test

`--verbose` lists every suite with how long it took to build, and every test in
it with its verdict and how long it took:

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

Suites print in label order, and tests in the order they're declared, whichever
finished first. The test process times each test itself, so building and
starting it isn't counted, and a suite's time is its tests' times added up.
Tests run side by side, so that can be longer than the whole run.

A suite's build time covers the steps it needed alone: checking and compiling
it, then linking its binary or emitting its bundle. Work that served several
suites is counted once, on the `shared build` line, instead of split between
them: loading the sources and the standard library, and one binary built for
several native suites, which `buri test` does whenever it can. A suite with no
step of its own says `built with others`. A binary or bundle the cache puts back
costs what putting it back took.

A cached suite shows the times, build included, from the run that cached it.
`shared build` counts this run's work alone, so a run served from the cache
prints none. A test `--filter` leaves out shows as `skip`, with no time.
Failures print after the list, where they print without the flag.

## Lint findings

A test run reports the lint catalogue too, where `REPO.buri` asks it to.
`lint { check_during_build: true }` runs the checks `buri lint` runs over the
targets being tested and reports them alongside the verdicts. Add
`fail_on_finding: true` and a finding becomes an error, failing the run the way
a failing test does. Both default to false.

Opt in here for the same reason you opt in on `buri build`, and a little more
so: you run this command more often than anything else, and a test suite is
where a helper quietly grows past `oversized-function` first.
[`repo-config.md`](../build/repo-config.md#lint) documents both fields.

A rule the same block turns off in [`rules`](../build/repo-config.md#rules) is
not reported here either, and a run under a smaller catalogue says which rules
those were.

## Where a suite runs

Natively, on the host, in the development profile. A suite that says otherwise
in `test { backends }` gets what it asked for, and `--output=js` or
`--output=native` says it for one invocation without editing a build file. On
`buri test` the selector names a backend. Those two are the whole list: a suite
that named no backend runs natively or does not run.

Sometimes a native run is not available, because this toolchain has no backend
for the host in this profile, no runtime archive, or no C compiler to link with.
Then it **refuses** the suite with `test-run-unavailable`, naming the
platform and the profile you asked for. `--release` is the case worth knowing
about: the release profile routes to LLVM, so a toolchain built without
`backend-llvm` refuses `buri test --release` rather than quietly handing it to
the development backend.

**A program the native backend has no body for is refused too**, naming the
intrinsic and the backend. Falling back onto JavaScript would pass the suite on
a backend nobody chose, turning a named gap into a wrong answer. A suite that
belongs on JavaScript says so with `test { backends: [JS] }`; anything else is
a toolchain bug worth hearing about.

**A `backends: [JS]` suite cannot paint a snapshot.** There is no painter in
the JavaScript runtime, so a `snapshot` call there fails the test saying so.

## Snapshots

`platform/effect/testing`'s `snapshot` paints a tree and compares the PNG against a golden in
the package's `test/__snapshots__/`. A mismatch fails the test like any other
assertion and writes `<name>.diff.png` beside the golden, showing where the two
disagree. A repository from `buri init` ignores `*.diff.png`, so a diff is
something you look at rather than something you commit.

The first test in a run to use a name takes its golden. A later test may
use the name too, but only to paint the same picture, with or without
`--update`. One that paints another fails:

```text
the snapshot "card" was already taken by lib/cardlib/test/card.buri "the card"
```

`--update` records what each `snapshot` painted as its golden instead of
comparing, and clears any diff left from an earlier run:

```sh
buri test //lib/cardlib --update
```

It records what it cannot read, so a golden that was never recorded and one
that is half a file both come back as whatever was painted. What it will not
record is a name that is not a file name — that fails under `--update` exactly
as it fails without it, because recording it would write outside the package.

Read the new PNGs in the diff before you commit them — recording a golden is
the whole review. The
[user interfaces guide](../../guides/user-interfaces.md#snapshots) covers what
the painter does and does not do.

## Coverage

`--coverage` counts the branches your tests take, prints a line per file after
the verdicts, and writes an lcov file. `--coverage=branch` says the same thing.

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

Every place your code picks one path out of several is a decision, and each
path is a branch:

| Decision | Branches |
|---|---|
| `if (c) { a } else { b }` | `a` ran, `b` ran |
| `match` | each arm ran |
| a guard, `.Some(n) if n > 9 =>` | true, false |
| `a && b`, `a \|\| b` | `b` ran, `b` was skipped |
| `x?` | execution went on, `?` returned early |
| `n.withDefault(0)` | `Some` or `Ok`, `None` or `Err` |
| `xs.filter(ctx, keep)` | `keep` answered `true` once, `false` once |

A call of a built-in that picks a path for you counts too:

- `Option` and `Result` helpers that pick by variant: `withDefault`,
  `withDefaultWith`, `map`, `mapCtx`, `mapErr`, `mapErrCtx`, `andThen`,
  `andThenCtx`, `filter`, `okOr`, `okOrWith`, `or`, `orElse`, `orElseCtx`,
  `mapOr`, `fold`, `isSomeAnd`, `isOkAnd`, `toList`, `toOption` and
  `errToOption`;
- list built-ins that call a predicate: `filter`, `filterCtx`, `filterMap`,
  `filterMapCtx`, `filterIndexed`, `any`, `all`, `find`, `findIndex`,
  `findLast`, `findLastIndex`, `count`, `takeWhile`, `dropWhile`, `partition`,
  `partitionPoint`, `mapOption`, `mapOptionCtx`, `chunkBy`, `deduplicateBy`
  and `unfold`, where `Some` counts as `true` and `None` as `false`;
- `indexWhere` on `Str`;
- `filter` on `Map`, `Set`, `OrderedMap` and `OrderedSet`, and `filterMapValues`
  and `alter` on `Map` and `alter` on `OrderedMap`.

```buri
export fn orZero(n: Option<Int>): Int {
    // Fully covered once a test passes `.None` too.
    n.withDefault(0)
}
```

Its branches sit on the line of its first argument, or of its `)`. Built-ins
that only work on data, like `trim`, `contains` or `sortBy`, add none.

A branch is covered once it runs. Only your repository's own source counts: test
sources, the standard library, the platforms, and the code a `derive` or a
comparison like `a < b` stands for don't. A branch in a generic function counts
once, whatever types it runs at. Paths are relative to the repository root, and
counts add up across suites and backends.

The lcov file has a `BRDA` record per branch, on the line of its `if`, `match`,
guard, `?`, or the right side of `&&` or `||`. Decisions sharing a line are
numbered left to right. A decision your tests never reached reads `-`, like the
`if` on line 16 here, under `--filter=circle`:

```text
BRDA:8,0,0,1
BRDA:8,0,1,0
BRDA:8,0,2,0
BRDA:16,0,0,-
BRDA:16,0,1,-
```

It keeps a `DA` record per line too, for editors that shade lines.

### MC/DC

`--coverage=mcdc` is stricter. On top of the branches, it asks whether each
condition of a decision is shown to decide the outcome on its own:

```sh
buri test //... --coverage=mcdc
```

```text
mc/dc coverage       branches   conditions    decisions
  lib/m/m.buri  16/26   61.5%  4/7   57.1%  1/3   33.3%
  total         16/26   61.5%  4/7   57.1%  1/3   33.3%
```

Every decision is in MC/DC, so 100% of its conditions implies 100% of the
branches. A decision is one of:

- a chain of `&&`, `||` and `!`, wherever it's written: an `if`, a guard, a
  `let`. A condition is shown when two runs that evaluated it to different
  values got different outcomes, and every other condition either matched or
  was skipped by short-circuiting in one of them. That's unique-cause MC/DC
  with masking, the form DO-178C accepts and clang's `-fcoverage-mcdc`
  implements. `a && b` tested with `(true, true)` and `(false, _)` takes both
  branches but never shows `b`;
- an `if` or a guard on a single condition, shown when both outcomes happened;
- a `match`, with a condition per arm, each shown when its arm ran;
- a `?`, an integer `/` or `%`, a `core/bits` shift and a call of a branching
  built-in such as `withDefault` or `filter`, each one condition, shown when
  both of its outcomes happened.

A decision counts once all of its conditions are shown.

A chain whose last condition is a tail call, as in `n == 0 || count(n - 1)`, is
one condition, shown when its right side both ran and was skipped. Reading that
call's answer would cost it the constant stack a tail call promises.

It also counts what `--coverage` leaves out:

- every instantiation of a generic function on its own, named in the lcov
  branch, as in `0 (T = I64)`, and `(never instantiated)` when no test reached
  one;
- each integer `/` and `%`, and each `core/bits` shift, which went on or
  aborted. Dividing by a nonzero constant can't abort, so `n / 2` and
  `n / (ROWS + 1)` count nothing. Neither does a shift by a constant
  inside its value's width, such as `bits.shiftRightU64(n, 56)`, or by a
  count masked inside it, such as `bits.shiftLeft(1, n & 63)`. A constant
  here is a literal, a `let` holding one, or `-`, `+` and `*` over those;
- the code a `derive` stands for, on the `derive`'s line, per operation and
  type: which variant, whether the other value is the same variant, and which
  field an `Equal` or `Ordered` stopped at, as in `Equal Point, x: differs`.

A derived operation counts where your code, a test or the standard library
calls it on your type, and inside another of your derived types. One reached
through a list's or an `Option`'s own walk isn't counted, and neither is one
the runtime calls itself, such as a failing test's report.

Integer overflow, indexing and the like have no abort to count: overflow is
undefined rather than trapping, and indexing answers an `Option`.

The lcov file gets an `MCDC` record per condition, both senses alike, naming the
condition and its decision:

```text
MCDC:4,2,t,1,0,'a' in 'a && b'
MCDC:4,2,f,1,0,'a' in 'a && b'
MCDC:4,2,t,0,1,'b' in 'a && b'
MCDC:4,2,f,0,1,'b' in 'a && b'
```

A single-condition decision names itself twice, as in `'n < 0' in 'n < 0'`, and
a `match` arm names its pattern, as in `'.None' in 'match n'`. A text over
80 characters is cut short with `...`.

The standard library, the platforms and reference counting stay out. The first
two aren't your code. Reference counting is the native backends' own business,
absent from JavaScript and not part of what the program means.

A coverage run builds its own instrumented artifacts and runs every suite, even
one whose verdict is cached, so the counts are always this run's. Verdicts,
output and the exit status are the same as without the flag. `--coverage` and
`--watch` together are refused.

## Watching

With `--watch`, `buri test` runs the same invocation again every time one of its
inputs changes, until you interrupt it.

**What it watches**, for every selected target: its closure's entry points,
`sources` and `testing/` sources; every file its generators read, whatever the
extension: their `inputs`, the schemas a check reads, and the tools; the suite's
own `sources`; every `BUILD.buri` in the repository; and `REPO.buri`. That is the
same declared list the cache keys are already made of. The loop polls each file
with one `stat` every 150 ms, so it acts on a save between 150 and 300 ms after
it lands, and a burst of writes becomes one run rather than twelve. Neither
interval is configurable. Nothing the toolchain writes can wake the loop,
because build output goes under `.buri/`, which is nobody's declared input.

**A new file is not watched until something declares it.** Sources are explicit
lists rather than globs, so a file you have just created is an input of nothing.
The loop does watch the `BUILD.buri` that will name it: run `buri gen`, and the
loop sees the build file change and picks the new source up with everything
else.

The loop also lists each selected
package's directory every sweep, so a file `unused-source` would report
appearing or going away starts a run. It reads no file to do it. When such a
file could be a schema another package's check reads, the loop also watches
every file the repository's generators read.

**One line separates each run**, carrying the time that triggered it, which run
it is, and the file that moved:

```text
── 14:02:31Z  run 7  lib/money/cents.buri ──────────────────────
```

The time is UTC and says so. The loop never clears the screen, and a run with
nothing to do prints nothing at all, not even the separator. `--explain` turns
that inside out and is at its most useful here: one line per suite per run,
saying `cached` or `run`.

**A run that does not build is a state, not an exit.** A `BUILD.buri` that stops
parsing prints its diagnostics and the loop keeps watching, that file included,
so the run that fixes it happens by itself.

Two combinations are refused before anything opens, each with the reason.
`--force`, because forcing turns every cache hit into a run, and the cache is
what makes a loop this cheap. And no terminal on standard output, because a
watch loop nobody is watching is a hung job. The terminal rule is this command's
alone: [`buri run`](./run.md) on a page blocks either way, because it is a
server.

Interrupting the loop is how it ends, and the shell reports the interrupt rather
than a verdict: `buri` exits with 128 plus the signal. A run in progress finishes
first; interrupt again to stop at once. Use plain `buri test` when you want a
status to branch on.
