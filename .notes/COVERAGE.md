# Test coverage

```sh
buri test //... --coverage
```

prints a branch count per file after the verdicts and writes
`.buri/coverage/lcov.info`:

```text
3 passed, 0 failed, 0 skipped (0.4s)

branch coverage
  lib/shapes/shapes.buri   3/5   60.0%
  total                    3/5   60.0%
lcov: .buri/coverage/lcov.info
```

`--coverage=branch` is the same. The lcov file has `BRDA`/`BRF`/`BRH` for
branches and `DA`/`LF`/`LH` for lines. A file counts when a suite loads it as
ordinary source: the standard library, the bundled platforms, generated
modules and test sources never do. Paths are the source map's
repository-relative names.

## Which branches count

`middle::coverage::decisions` is the one definition. A decision and its
branches, in branch order:

- `if`: then, else;
- `match`: each arm;
- a guard: true, false;
- `&&`, `||`: the right side ran, it didn't;
- `?`: went on, returned early.

The `match` `semantics` writes for `a < b` isn't one: its arms carry the
operator's span, which `float_operator` already relies on. Derived code and
`hand_written` bodies are built in the middle end, so they're never in
`Checked::bodies` and never in the universe. `else` is mandatory, so an `if`
always has both branches, and there is no `if let` or `let ... else`.

A call of a branching built-in is a decision too, with two branches:

- an `Option` or `Result` helper that picks by variant (`withDefault`, `map`,
  `andThen`, `orElse`, `okOr`, `mapOr`, `filter`, `isSomeAnd`, `toOption`, ...):
  `Some` or `Ok`, then `None` or `Err`;
- a built-in whose last argument is a function answering `Bool` or `Option`
  (list's `filter`, `any`, `find`, `filterMap`, `mapOption`, `chunkBy`,
  `unfold`, ..., `Map`'s `filterMapValues` and `alter`, `Str`'s `indexWhere`,
  and `filter` on `Map`, `Set`, `OrderedMap` and `OrderedSet`): the predicate
  answered `true` (or `Some`) at least once, and `false` (or `None`).

`middle::coverage::BUILTINS` lists them by module and name, and is the one
place to add one. The predicate is always the last argument. `isSome`, `isOk`
and friends aren't listed: the user branches on their answer, which already
counts. Data-only built-ins (`trim`, `contains`, `sortBy`) add nothing, and
nor do comparators, whose order isn't a `true` or `false` anyone tests.

`cli/tests/language/coverage_builtins.rs` keeps the list honest. It reads the
signatures of `core/*` and requires every exported function that takes an
`Option` or `Result` as its receiver, or a last parameter that is a function
answering `Bool` or `Option`, to be in `BUILTINS` or in the test's
`DOES_NOT_BRANCH` with a reason: `isSome`-style tests (the user's `if` counts),
`zip` and `flatten` (the outcome depends on two variants), assertions and
properties (the other answer fails the test). It also fails on a `BUILTINS`
name that is no longer such a function.

`any`, `all` and `find` count the predicate's answers too, not "stopped early"
against "ran to the end". The two pairs say the same thing, apart from an empty
list, and the predicate pair needs nothing from each function's own loop, so it
works the same for a bodyless intrinsic, a fused loop and a stdlib body.

A built-in's decision is reported on the line of its first argument after the
receiver, or of its `)` when it has none, so a chain counts each call on its
own line.

A decision is named by its kind and span, so monomorphized copies and suites
that load the same file share it. Its lcov line is where the choice is made: the
`if`, the `match`, the guard, the right side of `&&`/`||`, the `?`. The block
number is its place among the decisions on that line, ordered by that position.
A decision whose branches all count zero was never reached and reads `-`.

## MC/DC

`--coverage=mcdc` sets `Flags::mcdc` and keys its builds apart from
`--coverage`'s. On top of the branches above:

- **Conditions.** `middle::coverage::Tree` is an `&&`/`||`/`!` chain, which
  always has two conditions or more. Each condition adds to a number that only
  its path reaches: a true path of `a && b` is `a·T(b) + b`, a false one
  follows the true ones, and so on up the tree. The decision becomes
  `{ let p = <path>; coverage.hit(base + p); p < T }`, so a path is a key.
  `Tree::decode` turns a path back into each condition's value, or `None` where
  short-circuiting skipped it. The report pairs the paths that ran:
  unique-cause MC/DC with masking. The right sides of `&&` and `||` keep their
  probes, so an abort partway through still counts what it reached. A tree of more than 2³² paths keeps
  its branch probes and isn't counted, and so does one in tail position whose
  last condition can end in a call (`ends_in_tail_call`): numbering its path
  reads the call's answer, which takes the call out of tail position. A
  function that was built is judged on the built code, where a derived `==` is
  no call; one nothing built, on its checked body.
- **Every other decision.** The report reads these off the branch counts the
  probes above already keep, so they add no probes. An `if` or guard on one
  condition, a `?`, an abort and a branching built-in are one condition, shown
  once every outcome was taken. A `match` and a derived decision have a
  condition per outcome, each shown once taken. So MC/DC is a superset of
  branch coverage: all conditions shown implies all branches taken. Nothing is
  counted twice: the `if` whose condition is a `Tree` (`Decision::tree`) and
  the `&&`/`||` a `Tree` holds (`Tree::operators`) add none. A chain a tree
  doesn't count (tail call, too many paths) is one condition by its right
  side's two branches.
- **Instantiations.** `monomorphize::Program::instances` names the declaration
  and type arguments of each generic instantiation. A key carries the
  instantiation's name, so each one counts apart. A generic function no suite
  instantiated is `(never instantiated)`.
- **Aborts.** An integer `/` or `%`, a call of a `core/bits` shift, or a
  generic `/` or `%` at an integer type counts how often it was reached and
  how often execution went on, like `?`.
- **Derived code** (`coverage::derived`). Each call of a derived `Equal`,
  `Ordered`, `Show`, `Hash` or `ToJson` on a type the user derives it for first
  calls a shadow function: it walks the value as the derived code does and
  counts its decisions, and the program's call runs unchanged after it. The
  decisions sit on the `derive`'s line, named for the operation and type, as in
  `Equal Point, x: same`.

lcov gets `MCDC` records, one group a line, because lcov tells groups on a
line apart only by size, and `MCF`/`MCH`. lcov 2.4's man page says `MRF`/`MRH`;
its parser reads `MCF`/`MCH`.

## Which lines count

A line counts when a **site** starts on it. `middle::coverage::sites` is the
one definition:

- a function's body;
- each statement of a block, and its tail;
- each branch of an `if`;
- each arm of a `match`;
- a lambda's body.

A multi-line expression counts on the line it starts on.

## Where the probes go

Between monomorphization and `middle::run`, once, so all three backends get
the same probes and inlining copies them along with the code they guard.
`middle::coverage::instrument` puts a probe in front of every site in a user
file, then `middle::coverage::branches` one on every branch:

```text
coverage.hit(key)    // an inline intrinsic, like `test.leave`
```

A line's `key` is the file name and line, and a branch's is the file name,
the decision's kind and span, and the branch, each hashed to 53 bits so a
JavaScript number holds it exactly. Two probes on one line share a key and add
up.

- `if` and `match` get a probe at the top of each branch.
- `&&`, `||` and a guard become an `if` with a probe on each side.
- `?` has nowhere to put a probe on its early return. It becomes
  `{ let b = x; came back; let v = b?; went on; v }`, and the report takes
  "returned early" as "came back" less "went on".

- A variant built-in becomes
  `{ let a = recv; let b = arg; ...; match a { Some => hit, _ => hit }; f(a, b, ...) }`,
  so the probe runs once the arguments have and before the call.
- A predicate built-in's lambda becomes `fn(x) => { let r = body; match r
  { true => hit, _ => hit }; r }`. Any other function value is wrapped first:
  `{ let p = arg; fn(x) => p(x) }`. The probe sits in the predicate, so it
  counts the same whether the built-in is an intrinsic, a stdlib body, inlined
  or fused into another loop.

Lines go first, so the line pass never sees the `if`s the branch pass writes.

- **Native.** A runtime table row, `buri_rt_coverage_hit(key)`. The runtime
  adds to a table behind a mutex and registers an `atexit` handler on the first
  hit. An abort leaves through `exit`, so a failing test's branches still count.
- **JavaScript.** `$coverage_hit`, with a `process.on("exit")` handler.
  `emit_test_bundle` appends it to a coverage build's bundle
  (`build::coverage::JS`). It isn't in `runtime.js`, because a test bundle
  carries the whole runtime unminified.

A plain build never runs the pass, never names the key, and emits the same
bytes it did before.

## How counts come back

`buri` sets `BURI_COVERAGE=<root>/.buri/coverage/raw/<pid>` on every process
it spawns during a coverage run. Each test process writes one new file there on
exit, one `key count` line per key it hit. Results stay on stdout untouched,
so verdicts, output and exit codes match a plain run.

Each run gets its own directory, so two runs in one checkout never mix counts.
A run removes the directories of runs whose process is gone.

Each suite's front end also hands over its **universe**: every site line and
every decision in every user function it checked, from `Checked::bodies`, so a
function nothing monomorphized still has them. After the last suite reports,
`buri` reads every raw file, sums counts across processes and suites, puts them
against the universe, and writes the report. A key outside the universe is
dropped.
## Caching

A coverage run re-runs every suite. Serving a cached verdict would serve no
counts, and a recorded build may predate a whitespace edit that moved every
line.

- `suite_key` gets a `coverage` term, so plain and instrumented builds and
  verdicts never share a cache entry.
- Codegen units are keyed on their IR, which holds the probes.
- The verdict cache and the build records aren't read during a coverage run.
- Suites don't batch, so each suite's front end sees its own program.

`--watch` and `--coverage` together are refused at parsing.

## LLVM

`--release` reads the same runtime table, so the probe needs nothing from it.
`buri test --release --coverage` works wherever `--release` does.

## The standard library's gate

```sh
cargo run -p buri-stdlib-coverage              # measure and check
cargo run -p buri-stdlib-coverage -- --bless   # and rewrite the baseline
```

`BURI_COVERAGE_STD=1` counts the standard library as if it were the
repository's own source. It's a variable rather than a flag because only this
gate wants it; the platforms stay out either way.

The gate runs the conformance corpus under `--coverage=mcdc` four times:
JavaScript, JavaScript `--release`, the stencil backend and LLVM `--release`.
LLVM builds only under `--release`, so there's no LLVM debug run. The corpus
pins its suites to JavaScript, so the native runs move each one to the native
backends, except the six packages they can't build yet. The two JavaScript runs
must count every module alike, and so must the two native ones, or the gate
fails: a difference is a coverage bug. Their records merge into `coverage/stdlib.txt`, every module's conditions,
decisions and branches and the 30 with the most unshown conditions, and
`coverage/stdlib-mcdc.txt`, the baseline: conditions shown per module.

More unshown conditions, in total or in any module, fail. Deleting shown
conditions always passes, even though the shown share falls. A new module is
held by the total alone. Conditions are every decision's, not only
`&&`/`||` chains. The baseline was reset when `if`, `match`, `?`, aborts,
derived code and built-ins joined it, so it's a different measure from
before. CI's `stdlib-coverage` job uploads what it measured as
`stdlib-coverage-baseline`, and the next landing commits any drop in unshown
conditions in its own pull request, as it does the compiler's.
The counts don't depend on the host: a Mac measures what CI's x86_64 Linux
does, so the gate compares on any machine.

Each instantiation of a generic function counts on its own, as under
`--coverage=mcdc` anywhere, so a test that calls `list.map` at a new type adds
that instantiation's conditions.

## The compiler's gate

```sh
nix develop .#coverage -c cargo run -p buri-compiler-coverage                  # this host's numbers
nix develop .#coverage -c cargo run -p buri-compiler-coverage -- --against-ci  # gated as CI gates
```

`--against-ci` runs this host's shard, merges it with the other platforms'
shards from the newest CI run whose coverage passed, of a commit `HEAD`
contains, and gates as CI's `coverage` job does. Main's runs skip coverage for
a tree its `land/*` pull request passed, so that's usually the pull request
run of main's commit. `--run=<id>` picks another run. The shards download
once, into `target/coverage/ci/<id>`.

Those shards measured the green run's commit, so:

- Each of their lines moves where `git diff` from that commit puts it, and a
  changed line is dropped.
- A side this host took then and doesn't now counts as untaken everywhere: a
  change that stops it here most likely stops it everywhere. A difference
  between this machine and CI's macOS runner can do it too.
- A side this host takes in an unchanged line that CI's runner for this host
  didn't take counts as untaken. A physical Mac has instruction counters and
  CI's virtual one doesn't, so a branch on them would hide an untested branch CI sees. A
  new test reaching an old branch is held back too; CI counts it.
- A change that names `target_os = "linux"`, or changes a branch only the
  other platforms took, gets a warning that their shards are stale.

It lists the sides no test takes that the green run took, then the untaken
sides in changed lines, which the old shards can't vouch for, and says
whether those alone add untested branches. It gates on the counts alone;
the per-file lines are there to find the gaps.

A changed line may run on Linux alone. Then a macOS shard can't judge it, so
`--against-ci` exits 3 and names it. Both cases are in a file no shard here
built, or in code under a `target_os`, `target_env` or `target_vendor`
condition:

- a branch side in a changed line that no test here takes;
- a changed line of code no shard here built.

Code under a condition is the item a `#[cfg(..)]` names, through its `;` or
closing brace; a whole file after `#![cfg(..)]`; and the line of a `cfg!(..)`,
with any blocks it opens, `else` blocks included. A `cfg_attr` changes no code.

Anywhere else, Linux runs the code as macOS does, so an untaken side fails,
even in a file with such a condition elsewhere.
It fails too when the gate would fail even with Linux taking every side it
could.

Measure an aarch64 Linux shard, put both in one directory and gate them
together. With a Linux shard there, its changed lines count, and its
unchanged ones are held to CI's arm64 Linux runner as this host's are:

```sh
cargo run -p buri-compiler-coverage -- --against-ci=<dir> --run=<id>  # <dir>/mac, <dir>/linux
```

The Linux shard has to run where CI's does, or unchanged lines fall: a fresh
`~/.buri`, CI's apt tools and `CC=/usr/bin/clang`.

`coverage/compiler` measures the compiler's own branch coverage, counted from
`buri`'s end-to-end tests only; `cli/tests/README.md` has the rules. Some
branches only run on one platform, such as the Mach-O writer, arm64 code
generation and the macOS program store. So CI measures on x86_64 Linux, arm64
Linux and arm64 macOS and gates the merge:

- `--build` builds the platform's instrumented `buri` and its tests.
- `--measure` runs every test executable at once and writes what they took
  to `coverage.txt`, from `llvm-cov export`'s JSON. `--measure=<i>/<n>` runs
  part `i` of `n` of each executable's tests, so CI spreads a platform over
  `n` jobs.
- `--merge=<dir>` merges every platform, gates, and writes lcov to
  `target/coverage/lcov`: `<host>.lcov` for each platform and `merged.lcov`
  for all of them. CI uploads those as `coverage-baseline`, so main's
  uncovered branches can be read without running the suite.

A `buri` a signal kills counts nothing. Continuous-mode profiles (`%c`) would
count it, but most counts are worked out from others, which only holds for a
process that ran to its end. A killed one's counts said it ran lines it never
reached, and some came out below zero.

Every branch counts, races included. A side a race decides would be covered
on some runs and not others, so a test decides the race instead:

- `BURI_HOLD=<dir>` holds `buri` at a named point (`cli/src/hold.rs`). A FIFO
  there makes it wait for the test, as each sweep of a watch loop does, and a
  file of signal numbers has `buri run` raise them before or after it starts
  its program.
- A file a concurrent run would hold, such as the shared test runner's lock,
  is written by the test.
- Code a race shouldn't steer is written so the race picks data, not a
  branch: `stage_from` always links beside its target and renames over it.

A branch side is keyed by where its function starts, its condition's span,
which of the function's conditions with that span it is, and the side:

```text
branch 120 5  131 12 131 30  1  0  4     # function at 120:5, span 131:12-131:30, second copy, true side, taken 4 times
```

That counts what `llvm-cov report` counts, file by file. Instantiations of a
generic function start at the same place, so they share keys, as `report`'s
instantiation groups do. A guard on an or-pattern has one condition per
alternative, all with the guard's span, and the copy number keeps them apart.
lcov's `BRDA` lines can't: they merge every condition with the same span, and
they keep folded sides. A folded side has a constant count, so it never runs
and `report` leaves it out. The export doesn't say which sides are folded, so
each file's total takes off as many as `report`'s count for the file is short.

`cfg` is resolved per target, so each platform's binary has its own branches.
The key is a place in the source, so it means the same branch on every
platform:

- A side counts as covered when any platform took it.
- A side only some platforms compile counts once.
- A file's folded sides are the fewest any platform has. Fewer is safe: a side
  counted that isn't there only adds to the untested count.

So the merged total is every side some platform compiles, and nothing counts as
covered unless a platform ran it.

`debug_assertions` is a `cfg` too, so the release profile is one more
platform. CI's x86_64 Linux also measures a `buri` built in it, as
`x86_64-unknown-linux-gnu+release` (`--release` on `--build` and `--measure`).
A branch on `cfg!(debug_assertions)`, such as the stencil backend's IR check,
then counts both ways. That build turns off link-time optimization, which
changes how long it takes and not which branches it has. It also has
`alloc-counter`, so the allocations column of `BURI_PROFILE=1` counts both
ways too.

The gate counts untested branches, not the covered share:

```text
untested 64 of 18752
area crates/js 18 of 1210
0 of 340 cli/src/build/actions.rs
```

More untested branches in the total or in any area fail. Deleting tested code
always passes, even though it lowers the share: 3 untested of 1,000 is 99.70%,
and 3 of 900 is 99.67%. The ratchet lowers the total and each area whose count
fell, and keeps the rest. It still reads the older `covered total` lines, which
CI artifacts from before the switch carry.

`coverage/compiler-branches.txt` names the platforms it merges on its `hosts`
line, and a run is held to the baseline over those platforms alone. A
baseline from before the merge names one `host`, so the first merged run
compares x86_64 Linux's own numbers against it. The ratchet then
writes the merged baseline, unless the total or an area has more untested
branches. A run missing a platform the baseline has fails in CI, and
the ratchet never takes it. A file with more untested branches only warns,
since code moves between files, so the ratchet takes per-file counts as
measured. A local run measures one host, so it prints its numbers and
compares nothing.
