# Testing the toolchain

A compiler that exits 0 has proved nothing. These suites are built so a wrong
*answer* fails, not merely a program that fails to run.

## The tree

A **directory holding a `main.rs` is a test binary**. Everything else is a
**corpus** that one or more of them reads. Cargo discovers `tests/<name>/main.rs`
on its own, so a domain is a directory and needs no entry in `Cargo.toml`.

```
cli/tests/
  harness/              shared machinery, not a binary: the CLI runner and its
                        per-invocation hang cap, the scratch repository, the
                        bless-or-compare loop, and the seeded single-token
                        mutator `recovery.rs` draws from

  language/  main.rs    WHAT THE LANGUAGE DOES, on the reference backend
    conformance.rs        the conformance repository, the reject corpus
    standard_library.rs   core/* against itself
    corpus.rs             every source in the repository, as a corpus
    round_trip.rs         the conformance corpus through `core/buri/ast`
    golden_javascript.rs  what the JavaScript backend emits
  build/     main.rs    THE BUILD SYSTEM, driven as a user drives it
    repositories.rs       one repository per build-system rule
    example.rs            the worked monorepo
    closed_stdout.rs      `buri … | head -1`: SIGPIPE, quietly, and no hang
    incrementality.rs     what the cache may and may not do
    hermeticity.rs        spawn determinism, concurrency, reproducibility
    watch.rs              the input set, and what an edit re-runs
    verbose.rs            what `buri test --verbose` prints that a golden
                          blanks: each time's unit, build times against the
                          run, old cached verdicts, and the list under `--watch`
    monorepo.rs           a large repository's `buri test //...`, scaled down
    serving.rs            `buri run` on a page: a real process, a real socket,
                          the shell for every route, and a rebuild served
  native/    main.rs    THE NATIVE BACKENDS, and the runtime they link
    link.rs               bytes in, an executable out
    runtime.rs            the buri_rt_* C ABI, driven from C
    driver.c              …the C it is driven from
    float_parity.rs       3.8 million doubles, native `show` against JS
    conformance.rs        gated on `backend-stencil`
    llvm.rs               gated on `backend-llvm`
    stencil.rs            gated on `backend-stencil`: the copy-and-patch
                          backend, its leak parity, and its cross emission
    agreement.rs          gated on either: VALUE-MODEL.md §12, both backends
    matches.rs            gated on either: the generated matches, on every
                          backend, and the generator that writes them
    e2e.rs                gated on either: WHOLE PROGRAMS, real processes, real
                          sockets, real signals — the top of the trust ordering
      e2e/shapes.rs         large data shapes: wide enums, long matches,
                          tuples and templates, deep nesting, big records
    closed_pipe.rs        gated on either: a reader that goes away gives a
                          compiled program an `Err`, natively and on JS
    growth.rs             gated on either: the generated `growth/` corpus, its
      growth/generator.rs   output and its allocations bounded, and the
                          generator that writes it
    shared.rs             what more than one backend suite needs and none owns
  docs/      main.rs    THE DOCUMENTATION, held to the bar the code is
    documents.rs          what the documents are: fences, links, staleness
    examples.rs           what the documents show: every example compiles
  vectors/   main.rs    GROUND TRUTH FROM OUTSIDE, replayed offline
    lean.rs               the Lean model's exhaustiveness verdicts
    proto.rs              protobuf's own conformance exchanges
  formatting.rs         THE FORMATTER — a domain of one, its own binary
  adversarial.rs        HOSTILE INPUT — deliberately its own process
  failing.rs            A FAILING RUN — the report a user reads, pinned
  fuzz.rs               INPUT NOBODY CHOSE — generated and mutated, against
                        properties, with its findings recorded as it goes
  recovery.rs           ONE TOKEN WRONG — what the toolchain says about a
                        mistake, as invariants over the whole corpus
  checking.rs           THE SAME MISTAKES, PINNED — one broken source and the
                        page the front end prints for it, case by case
  linting.rs            AND WHAT THE RULES STILL SAY — a lint fixture with one
                        token wrong, through a one-package repository
  ci.rs                 THE BUILD THIS TOOLCHAIN WAS BUILT BY — what
                        `.github/workflows/ci.yml` promises, and the liveness
                        gates that say the toolchain did not degrade

  conformance/          a Buri repository: `test/` blocks on language semantics
  ast_round_trip/       a Buri repository of one binary: the driver
                        `language::round_trip` runs, which rewrites a corpus
                        through `core/buri/ast`'s `parse` and `print`
  reject/               programs that must not compile, with their diagnostics
  crash/                programs that compile, then abort, saying why
  example/              the worked monorepo, and the largest Buri here to read
  repositories/         whole repositories, one per build-system rule
    concurrency/          …and one per concurrency-and-servers claim: actors,
                          scopes, arenas, the sockets double, imports, a
                          print's Result
    platform/             …and the host a program is handed on node: the
                          filesystem, the environment and a child process,
                          through `buri run`; and a page's `Storage`
    serving/              …and the page `buri run` serves: the build, the two
                          refusals, and the repository `build::serving` starts
                          a real server over
  golden_javascript/    one construct per case, with the code it emits
  formatting/           an `input.buri` and the one `expected.buri` allowed
    generated/          the same, a thousand of them, written by the mutator
  checking/             clean/ and cascades/: a broken source and its page
  linting/              a broken lint fixture and the findings it still draws
  proto/                vendored schemas, a testee, and the recorded exchanges
  failing/              one directory per failure shape, with its report
  fuzz/                 every finding a search has made, minimised, replayed
  growth/               programs that grow a list, a string or a record, each
                        with the line it prints and the blocks it may allocate
  matches/              generated match programs, each with the output it must
                        print
  recovery/             every construct crossed with every mutation shape, with
                        the exact message, span and edit each must produce
  message-audit/        run.sh: the diagnostics put to a model, one question
```

**Thirteen binaries**, so a full run links thirteen times. Corpora sit at the
top level because suites share them: `language::conformance` reads
`conformance/` on the JavaScript backend while `native::conformance` and
`native::stencil` read it on the copy-and-patch one, and four suites read
`crash/`. CI's `llvm-conformance` job runs `native::conformance` again with
`BURI_CONFORMANCE_BUILD=llvm-release`, on the release backend. That split is written into the corpus — each
`conformance/lib/*/BUILD.buri` declares `test { backends: [JS] }`, because
`buri test` runs a suite natively by default and the reference run has to stay
the reference one. A divergence then means one backend is wrong, rather than two
sets of assertions disagreeing.

## The suites

| Binary | What it proves |
|---|---|
| Unit tests (`cli/src/**`, `#[cfg(test)]`) | The lexer, parser, textproto reader, type unifier, JS printer, minifier, SHA-256, and SCC finder do what they claim in isolation. |
| `language` | That a program means what SPEC says. The conformance repository through the real `buri test`, the reject corpus with its diagnostics recorded exactly, `core/*` typechecking against itself, every source in the repository parsing and formatting to a fixed point, and what the JavaScript backend compiles each construct to. |
| `build` | What the build system does. One repository per rule with a manifest of what the CLI does in it, the worked monorepo, what the cache may and may not do read off `--explain`, that an action's spawn is deterministic and a perturbed environment changes neither bytes nor verdicts, what `buri watch` declares and re-runs, and the page `buri run` serves — read back over a socket from a real process. |
| `native` | That the native backends agree with the reference one, and that the runtime under them holds. Bytes in and an executable out, the `buri_rt_*` C ABI driven from C, 3.8 million doubles of float rendering, whole programs through the copy-and-patch backend and LLVM, and VALUE-MODEL.md §12 row by row under both. `e2e` sits at the top of the trust ordering below. |
| `docs` | That every fence is scannable and tagged, every link resolves, the assembled `SPEC.md` is not stale, and every example in every topic — and in the root `README.md` — compiles. |
| `vectors` | That the Lean formalisation and protobuf's own conformance runner still agree with this toolchain. It replays checked-in vectors, so the suite needs neither tool installed. |
| `formatting` | A directory per decision the formatter makes. Plus: every output is a fixed point, keeps its comments and tokens, and fits the margin. |
| `adversarial` | That no input panics the toolchain. Malformed sources, build files, schemas, flags and language-server messages, through the binary, asserting on *how* it stops rather than on what it says. |
| `fuzz` | That the properties every other suite states over a corpus also hold over input nobody chose. No mutation of a checked-in source panics the toolchain; the formatter is a fixed point that keeps its tokens and comments on shapes nobody wrote; the benchmark generator emits programs that compile at points no profile names; the same input twice says the same thing; and a generated program prints the answer the generator computed — under every backend, and with unreachable code inserted into it. Bounded and seeded in CI; `BURI_FUZZ_SECONDS` soaks. |
| `recovery` | That one mistake reads as one mistake. Every compiling source in the repository, with a token deleted, inserted or exchanged, held to six invariants: one diagnostic per mistake, its caret at the mistake, its `fix` naming the token, no type error invented downstream, and the file still formatting. Plus a curated case per construct-and-mutation pair pinning the exact message, span and edit — every construct the grammar has against a missing closer, a stray token, a swapped pair, a deleted `,`, an unterminated string, a missing `;`, a keyword where a name goes, and a truncated file. A case whose recording reads wrong carries `// ISSUE:` naming what was filed about it. Each invariant is held per mutation shape. Where the mutated text has a second reading the grammar accepts, it is held against a ceiling rather than zero, and `ceiling()` states which rows those are. A ceiling is a **percentage of the row's population**, read off a `BURI_RECOVERY_CAP=0` run, so a source landing in the repository cannot tip a row whose per-case behaviour did not change. |
| `checking` | The same mistakes, pinned rather than counted: seven hundred mutated sources with every error the front end reports about each one recorded beside it. A case whose errors are exactly the parser's lives under `clean/`; one the mistake led the checker into lives under `cascades/`. So a recovery that stops a cascade shows up as a file changing sides. |
| `linting` | What `buri lint` still finds in a file that did not parse whole: each lint fixture's source with one token wrong, through a repository of one package per case, with the whole report recorded. Two rate ceilings over the population — the mistake invents no finding, and a finding whose evidence survived still fires — plus a parity: every case compares the set `buri lint` prints against the set the language server publishes, because two halves that go quiet together keep any rate they like. |
| `failing` | That a failing `buri test` fails *well*. It pins the report a user reads — line, expected, got, counts, exit code — byte for byte across every value shape, abort, title edge case and multi-module ordering. |

Everything but the unit tests drives the real `buri` binary, because that is what
a user runs.

## The trust ordering

Which suite to believe when two disagree, and the rules that keep the ordering
from being a preference nobody enforces.

### The tiers, most trusted first

| | Tier | What it runs | Where it lives |
|---|---|---|---|
| 1 | **End to end** | A whole program, built by a real backend, in a process of its own, talking over a real socket and receiving a real signal. | `native/e2e.rs`, and the server rows in `native/stencil.rs` and `native/llvm.rs` |
| 2 | **Repository** | A repository on disk, one `buri` command, and what it printed — the CLI a person types, over a package graph, with a linked test binary underneath. | `repositories/*`, `failing/`, driven by `build::repositories` and `failing.rs` |
| 3 | **Conformance** | The same corpus of `test` blocks under every backend, so a divergence is a failure in exactly one of them. | `conformance/`, read by `language::conformance` and `native::conformance` |
| 4 | **Agreement** | One source through two backends, compared byte for byte. | `native/agreement.rs` |
| 5 | **Runtime crate** | `cli/runtime`'s own `#[test]`s: the acceptor, TLS, WebSocket framing, the mailbox, the arena — both ends of a wire, inside one process. | `cli/runtime/*.rs`, reached by `native::runtime` |
| 6 | **Compiler unit** | A function, a hand-built `Program`, a table. | `cli/src/**` `#[cfg(test)]` |

The higher a tier, the fewer of its assumptions are the test's own — and the
less precisely one failure names what broke. That is the trade, and it is why no
lower tier is demoted. A red row in tier 5 says which function; a red row in
tier 1 says which program.

The ordering came out of an incident. A rename stopped `failing/task_order/`'s
fixture compiling, a later commit blessed its golden down to
`0 passed, 0 failed, 0 skipped, 1 failed to compile`, and everything under it
stayed green for two waves. **A lower tier staying green says nothing about
whether the thing a user runs still works.**

### The rules

**1. Every feature's happy path *and* its signature failure get a test at the
highest tier that can reach them.** Not a rate, not a sample: the two named
cases. A green happy path says a thing worked on the day somebody wrote it; the
failure beside it says the mechanism is still connected. So `e2e::a_tls_port_…`
proves a TLS port answers TLS *and*, on the same listener a moment earlier, has
nothing to say to a plaintext client. Every case under
`repositories/concurrency/` ends with the edit that makes its subject fail, and
records the report.

**2. A golden can never collapse into the absence of one, silently.**
`harness::no_golden_has_collapsed` runs at the end of every `run_corpus` and at
the end of `failing.rs`'s `recorded_failure_reports`, over the bytes the run
just wrote. It is set equality in **both** directions against
`harness::A_RUN_THAT_ASSERTED_NOTHING`. So a case that starts recording
`failed to compile`, `failed to run` or `0 passed, 0 failed` fails, and a case that is
*supposed* to record one and has stopped fails too. The corpus runner calls it
rather than it being a `#[test]` of its own: under `BURI_BLESS=1` a separate
test races the blesser and reports the golden it is in the middle of fixing.

Blessing may rewrite what a report *says*. This is the one thing it may not do.

**3. Every end-to-end test binds loopback, and every wait has a deadline.** A
server thread once sat in `accept()` with no deadline while the test thread
called `join()`, on a host where `localhost` resolves to `::1` first, and it
took a CI job with it. So:

* the program binds `port: 0` and prints the port; the client dials
  `127.0.0.1`. A test that picks a port and hopes races the pick against the
  bind;
* a dial that must be refused aims at `shared::RefusedPort`, never at a port
  bound and dropped, which another test's server can be handed first;
* every connect, read and write carries `shared::server_deadline()`;
* start a native program with `shared::spawned` or `shared::started`, so the
  deadlines start once it runs. macOS holds a fresh executable inside `exec`
  until `syspolicyd` has assessed it, and under load that queue alone took
  longer than 20 seconds. Where a clock is already running when the program
  starts (a peer's accept, a server's idle timeout), call `shared::admitted`
  on it first;
* **read a reply until it is whole, never to a byte count.** A loop that stops
  at "some bytes arrived" asserts about whatever the kernel coalesced into one
  segment. `e2e::Until` lets the caller say what a complete answer *is*: the
  peer closed, or one whole TLS record. `e2e::read_loop_tests` is that rule with
  a peer of its own that answers in two writes, so the loaded-runner split
  happens every time instead of on CI only;
* every wait on a child goes through `shared::waited`, which polls and **kills
  what it could not stop** — `Child::wait` has no deadline;
* join every thread, and read the client's answer *before* joining the server,
  so a client that failed reports as the client failing;
* two things bound a `#[test]` here: the harness's per-invocation hang cap
  (`harness/hang.rs`) for anything it spawns through the CLI, and each CI job's
  `timeout-minutes` outside that. The cap kills a child's process tree only
  when it is **asleep and spending nothing** — nothing in it running or waiting
  to run, and no processor time — which it reads out of `/proc` or `libproc`.
  Neither half alone works: a wall clock cannot tell a stuck build from a slow
  one, and processor time cannot either, since a starved spinner may get none
  and macOS may not have flushed its counters. A thread queued for a core is
  runnable at nought per cent of one, and that is the fact that separates
  them. `fuzz.rs` reads the same tree for the children it spawns itself, and
  words the verdict into a finding instead of a panic — plus the one bound the
  rule cannot state: a **ceiling on processor time**, because a program looping
  for ever is busy, and a fuzzer has to write that down rather than leave it to
  the job.

A broken server is a failing test with a sentence, never a job CI has to kill.

### The exceptions, and why each is one

Three claims cannot reach the tier they belong at, all because of
`language::corpus::dependencies_stay_behind_the_bar`: the workspace may not grow
a dependency for a test, `[dev-dependencies]` included.

**A test cannot use a TLS or WebSocket library.** The only `rustls` and the only
`tungstenite` here sit inside the runtime archive, so the protocol-level claims
— handshake, multiplexing, masking, fragmentation, the close handshake — live at
tier 5 in `cli/runtime/net.rs`, where both ends of the wire are reachable. Tier
1 asserts the half only it can: that a *Buri program's* `Server` opened the port
that answered. Its clients are hand-written. `e2e::client_hello` is the smallest
TLS 1.2 `ClientHello` a `rustls` server will answer, at 1.2 precisely because
1.3 encrypts the ALPN answer. `shared::Talking` is one masked text frame at a
time.

**A repository fixture cannot run a server.** `repositories/` reaches a native
backend through `buri test`, and a test source holds no host (SPEC
4.1.1). So a repository case asserts the *graph* refusal —
`build-files/server_on_a_page` — and anything that runs a listener sits at tier
1, in a process of its own.

`build::serving` is the one listener outside that rule, and it is the toolchain's
rather than a program's: `buri run` on a page binds the port itself, and a page
is a JavaScript artifact, so no backend and no runtime archive is involved. It
sits with the build-system suites because that is what it drives, and it holds
to every tier-1 rule about sockets — `--port=0` and the port read back off the
command's own output, a deadline on every wait, replies read to the peer's
close, and the child killed on the way out however the row leaves.
`repositories/serving/` is the fixture it shares with the manifest case that
pins the halves a command which *finishes* can pin.

**`networking-unavailable` has no whole-process row.**
`runtime_native::net()` reads a file `cli/build.rs` writes beside the archive
and `include_str!` bakes into the binary, so *running* that refusal would mean
building `buri` a second time with `BURI_RUNTIME_NET=0`.
`e2e::the_refusal_a_toolchain_without_networking_names_what_a_real_server_reached`
stands in its place: it drives the real front end over a real `server.bind`-and-
`run` source and asks the refusal's own seam what it would say, recording the
eight intrinsic keys such a program actually reaches.

**Two reactive-graph claims stop at tier 5, because the language will not let a
program make them.** A memo's and a watcher's body receive a `Scope`, which
grants reading the graph and nothing else — so no Buri source can write a signal
from inside a computation, and none can create a node there either. The step
budget a runaway update meets, and the disposal of what the previous run
created, are therefore unreachable from `conformance/lib/ui/` and live in
`cli/runtime/ui.rs`, where both ends of the graph are. Everything a program
*can* express about the graph is in the conformance corpus and runs on both
backends.

## Running them

```
cargo nextest run --workspace --exclude website --exclude buri-llvm && cargo test -p buri --doc # everything
cargo test -p buri --test language                    # one domain
cargo test -p buri --test language conformance::      # one suite in it
cargo test -p buri --test native
cargo test -p buri --features backend-llvm --test native
BURI_RECOVERY_CAP=0 cargo test -p buri --test recovery   # every case, not a stride
```

The toolchain is `buri` and the crates under `crates/` (`design/CRATES.md`), so
the first line asks for the whole workspace. It leaves out `website`, which CI
tests on its own, and `buri-llvm`, which needs LLVM installed: `cargo test -p
buri-llvm --lib` is its unit tests. A unit test that compiles a snippet needs
`driver`, which is `buri`'s, so those live in `cli/src/compiler/tests/` rather
than beside the pass they test.

A module is a name prefix, so `--test language conformance::` selects exactly
what `--test conformance` used to.

Run them inside `nix develop`. Its rustc is the one CI uses, pinned in
`rust-toolchain.toml`. To bump it, change `channel` there and run
`nix flake update rust-overlay` if the overlay doesn't know the new version yet.

The shell can't set one thing: `localhost` must resolve to both `::1` and
`127.0.0.1`, for the tests that dial the next address when the first refuses.
macOS and CI's runners do. A stock Ubuntu image maps `::1` to `ip6-localhost`
alone, so add the name:

```
echo '::1 localhost' | sudo tee -a /etc/hosts
```

The first line is the whole suite. `cargo test -p buri` runs the same set, but
one binary after another, which is over ten minutes on a ten-core mac. nextest
runs every test in a process of its own and keeps the machine busy instead.
It doesn't run doctests, hence the second command. `.config/nextest.toml` only
schedules: it starts the longest tests first, runs 36 at once because most of
them are waiting on macOS's check of a new executable (`design/PERFORMANCE.md`
§6.51), and never kills, retries or filters one
(`ci.rs::the_runner_config_never_kills_retries_or_filters_a_test`).

Bless with `cargo test`, not nextest. A blessing corpus is written once per
process, so one process per test would write it from several at once.

```
nix develop .#coverage -c cargo run -p buri-compiler-coverage             # the compiler coverage gate
```

The gate builds `buri` with branch coverage, runs `buri`'s tests uninstrumented
against it, and holds the compiler's untested branches to
`coverage/compiler-branches.txt`. Only `buri` processes count: a test that calls
the compiler in-process adds nothing, and every `buri` it starts adds its
profile.

The count of untested branches never goes up, in total or in any area.
Deleting tested code always passes; one new untested branch fails. An area is
a compiler crate or a part of the CLI (`lint`, `format`, `test`, `run`,
`serve+watch`, `language_server`, `build`, `documentation`, and `other` for the
rest of `cli/src`), and `AREAS` in `coverage/compiler/src/main.rs` maps every
counted file to one. A failing run names the area and its files that gained
untested branches. A file in no area fails too, so a new crate needs a row.

Each landing runs the ratchet on CI's last measurement of main and commits it
in its own pull request: the total and each area with fewer untested branches
take the new count, the rest keep theirs, and the per-file counts follow the
run. A file with more untested branches only warns, since code moves between
files.

The baseline merges x86_64 Linux, arm64 Linux and arm64 macOS: a branch counts
when any of them took it (`design/COVERAGE.md`). A local run measures one host,
so it prints its numbers and compares nothing. CI's `coverage-baseline`
artifact has lcov for each platform and for all of them merged, so the branches
no test reaches can be read off main without running the suite:

```sh
gh run download <run> -n coverage-baseline -D /tmp/coverage
awk -F'[:,]' '/^SF:/ {f = $2} /^BRDA:/ && $NF == 0 {print f ":" $2}' /tmp/coverage/lcov/merged.lcov   # file:line of each side no platform took
```

The gate counts everything the CLI runs: `cli/src` (every command, the build
system, the language server, the documentation) and `crates/*/src`.
`coverage/compiler.txt` breaks the total down by area and by `cli/src`
module. Raise coverage in the compiler and type checker first: `crates/syntax`,
`crates/semantics`, `crates/middle` and the backends.

A `buri` killed by a signal writes no profile, because the profile is written
at exit, and writing it from a signal handler counts whatever other threads
were part-way through. So the page server and the `--watch` loops stop cleanly
on a signal (`commands/interrupt.rs`), and everything else exits by itself.
A test ends a `--watch` loop under `script` with Ctrl-C (`harness::ctrl_c`),
never by killing `script`: that hangs up the terminal, and whether `buri` then
writes its profile is a race.

Process per test also means a `OnceLock` no longer shares work across a
binary's tests. Four things still need to be shared by the whole run, so they
are named for it (`sweep::run_name`): the corpus pool's permits, the C driver
`native::runtime` runs, the conformance binaries `native::conformance` and
`native::differential` both run (`conformance::linked`), and `checking`'s
corpus, two CPU-minutes that four tests read. The first process to take a
lock file builds the shared thing and the rest read it.

**A program runs from the file that first held its bytes.** macOS checks every
new executable on its first launch, about 0.2 s each and one at a time. So the
native suites hand each linked program to `kept::settle` (`harness/kept.rs`),
which keeps one file per distinct executable under
`CARGO_TARGET_TMPDIR/native-programs` and turns the fresh output into a
symbolic link to it. Tests still compile and link every time, and run the bytes
they linked. Bytes repeat across runs because the runtime archive sits at a path
named for its digest: the linker writes that path into every executable.

**The cross runtime is built once per input.** A `linux-x86_64` link from a
mac needs the runtime built for that target, a release build of the whole
crate. Every `buri` the harness starts shares one `BURI_HOME` for it, kept
under `CARGO_TARGET_TMPDIR/cross-homes` and keyed by the code that does the
building (`kept::shared_cross_home`). Buri's own key covers the rest: runtime
sources, triple, features and toolchain. So the build runs from cold whenever
any of them changes, and is reused otherwise.

The cold build happens in the test process, before any step runs
(`kept::warm_cross_runtime`, called by `native::cross` and by `run_corpus` for
a corpus whose manifests or repositories name a Linux variant). Every other
test that wants it waits for it, so a corpus that never links for Linux skips
the wait.
Inside a step, sccache would run it in its server, outside `buri`'s process
tree, and the hang cap would see a `buri` doing nothing and kill it.

**A long corpus is several tests.** nextest can't spread one test over cores,
so a corpus that a single test walks holds the run open for as long as it
takes. `shards!` (`harness/shard.rs`) turns one into a module of tests, where
`shard_k` of `n` checks every `n`th case from `k`:

```
conformance::rejected_programs_are_rejected::shard_0 … shard_7
conformance::rejected_programs_are_rejected::every_case_is_in_exactly_one_shard
```

The second line is the coverage check: the shards together hold every case of
the real corpus, once each. A corpus-wide floor, like `differential`'s forty
files, becomes each shard's share of it rounded up, so passing shards always
add up to at least the old floor. Selecting by name still works, because a
module is a prefix: `cargo test -p buri --test language conformance::rejected`.

The `test` legs run `cargo test -p buri`'s set **with its binaries
overlapped**, in four lines of inline shell in `.github/workflows/ci.yml`:

```
cargo test -p buri-rt-tests -p buri -p buri-<crate>... --no-run --message-format=json-render-diagnostics \
  | jq -r 'select(.profile.test == true) | .executable | select(. != null)' > units.txt
xargs -P "$(( $(getconf _NPROCESSORS_ONLN) * 2 ))" -n 1 \
  sh -c 'exec "$0" --test-threads=2' < units.txt
```

`cargo test` starts the test binaries one after another, and these suites are
latency-bound rather than core-bound, so most of the machine sits idle. On run
33981313436's arm64 leg the step took 424 s, of which **145 s was compiling and
280 s was running fifteen binaries in a queue**. Started together on a ten-core
mac the same fifteen take **83 s against 165 s**, for about 400 CPU-seconds
either way.

Both numbers in that snippet are measured. `--test-threads=2`, because a core
with one runnable thread idles through the `cc` and child-process stalls the
second hides. **Twice** `nproc` of workers, because `native` is the longest unit
by a factor of two and cargo emits it fourteenth of fifteen; at `nproc` workers
it starts last and holds the run open alone. Sorting the list is the other fix
and we do not take it: neither binary size nor test count predicts runtime here,
so any order worth having would be a hand-written list of domain names, and
`ci.rs::the_suite_is_asked_for_as_a_whole` forbids one.

**A corpus runs its cases at once.** A repository case is a scratch copy and a
few `buri` invocations, and almost all of what one costs is waiting on those
children — so `run_corpus` hands the cases to a pool (`harness/pool.rs`) rather
than walking them. The `ui` corpus went from nine cases to thirty-five with the
snapshot sweeps and from 35 s to 202 s with it; the pool puts it back at 31 s,
where the floor is now its single longest case rather than the sum.

Two rules keep that from changing what a run says. **The order is the
corpus's**: each case fills a `Golden` of its own and they are absorbed in the
order the case directories sort in, so a failing run prints exactly what a
one-case-at-a-time run printed, and the earliest case to panic is the one
re-raised. **The width is the run's**: tests run side by side, so every case
takes a permit from one gate shared by the run (lock files, so it spans
nextest's processes) and the number in flight is `available_parallelism`
however many corpora are going. A waiting thread asks for a seat every 10 ms
through handles it opened once, because a full run spends hours of thread time
waiting, and opening each seat per ask was about 150 CPU-seconds of it. No
process takes a seat while another holding fewer waits, so a corpus that gets
the seats first can't keep them (`design/PERFORMANCE.md` §6.38).
Nothing else is shared — a scratch tree is
named for the process and a counter, goldens live one directory per case, and
no case in a corpus that comes through `run_corpus` opens a socket.

Cases still build their stdlib cache each from cold, and a warm `.buri` copied
in would not be free: a recorded report carries its own cache counts
(`1 passed, 1 failed, 0 skipped (0.0s, 1 cached)`), so seeding one would rewrite
goldens across the corpora rather than only speed them up.

**Where a failure's evidence lands.** Every suite works on a copy under
`CARGO_TARGET_TMPDIR`. Nothing writes into a checked-in tree, so the suites hold
no lock, run in parallel, and two `cargo test` runs in two shells do not
collide. `BURI_KEEP=1` leaves the scratch directories behind, and a panicking
test leaves its own regardless: a failing test's evidence is the directory it
failed in.

A run also sweeps that directory once, before it makes its first tree
(`harness/sweep.rs`). Most scratch removes itself when its `Scratch` drops, and
a native test's own directory (`sweep::owned`) when the test passes. The
native suites' shared per-process trees — `native-stencil-<pid>` and its siblings,
about 180 MB a run — are named for the process so two overlapping runs cannot
share one, and nothing deletes them; fourteen gigabytes of them filled a disk
twice. The sweep takes only what has not been written to for **two hours**,
which no live run can manage, and it does not run at all under `BURI_KEEP`. It
never takes the current runtime archive, and it takes kept programs and cross
homes one at a time, each under its lock.

### Reproducing a Linux CI leg on a mac

A `test` job is a container with the toolchain in it, then the same
`cargo test -p buri`. The container needs `CC=clang` and the musl `rust-std`:
`cli/build.rs` degrades silently without either, and `ci.rs`'s liveness gates
say so before the suite spends ten minutes proving nothing.

```
docker run --rm -it -v "$PWD":/w -w /w rust:latest bash -c '
  apt-get update &&
  apt-get install -y --no-install-recommends clang lld mold llvm binutils musl-dev musl-tools &&
  rustup toolchain install &&
  rustup target add "$(uname -m)-unknown-linux-musl" &&
  CC=clang cargo test -p buri'
```

`--platform linux/amd64` on the same line runs the x86-64 leg under emulation,
slowly enough to be an overnight answer rather than an edit loop. The image
also needs bun (`.bun-version`) and node (the major in `.node-version`), or the
tests that run programs under them fail.

### Skips: none, on any machine

A test can fail to run here in three ways, and each has an answer.

**`#[ignore]`.** There are **none** in the whole repository, and
`.github/known-skips.txt` is the empty list that says so.
`cli/tests/ci.rs::the_only_ignored_tests_are_the_ones_named_here` walks the tree
and fails if the set it finds is not exactly that file's. In order of
preference: fix it; mark it "not run here" on the hosts that genuinely cannot
answer it (below); or delete it, if nobody wants the behaviour it asserts. A row
in that file is a named defect rather than a permission.

**A host that cannot run it.** A Linux-only or x86_64-only test is marked

```rust
#[cfg_attr(not(target_os = "linux"), ignore = "not run here: needs a Linux host")]
```

so other hosts list it as skipped in the suite summary, never as a pass.

**A missing tool.** Some tests need node, a C toolchain, or a stencil library
for their triple. When one is missing, `harness/ci.rs::missing` fails the test
and names it, on every machine. The flake's dev shell has every tool, so run
the suite inside `nix develop`.

**Deferrals.** `repositories::language_server_speed` and
`repositories::monorepo_test_budget` assert time rather than work, so they
return early unless `BURI_PERF` is set, and they mean nothing outside
`--release`:

```
BURI_PERF=1 cargo test --release -p buri --test build -- repositories::language_server_speed repositories::monorepo_test_budget
```

The first holds every editor request to 50 ms. The second holds a cold, a
comment-edit and a warm `buri test //...` of a generated repository to bars of
their own. None fails on a single reading: a run over the bar measures its
whole session again, up to three times, and holds each measurement to the
fastest time it was seen in (`best_of`). The measurement repeats, not the
assertion. CI runs them on its arm64 runner
(`.github/workflows/ci.yml`, `language-server-budget`), where
`BURI_PERF_BUDGET_SCALE` widens the bar for a slower machine. They name that job
through `ci::deferred_to`, and
`cli/tests/ci.rs::every_deferral_names_a_job_that_still_asks_for_it` holds the
name to a job that exists — a deferral whose job has been renamed is a plain
skip.

### The runtime crate's tests are their own package

`cli/runtime` can't hold a `Cargo.toml`, so `runtime-tests` compiles the
same `lib.rs` as an rlib and its tests run as `-p buri-rt-tests`, one nextest
process per test. It uses the runtime's default features. Test the others with:

```
cargo nextest run -p buri-rt-tests --no-default-features --features paint   # BURI_RUNTIME_NET=0
cargo nextest run -p buri-rt-tests --features net-h3                        # BURI_RUNTIME_NET_H3=1
```

`language::corpus::the_runtime_tests_build_the_shipped_runtime` keeps its
dependencies, features and locked versions equal to `cli/runtime/manifest.toml`
and `manifest.lock`.

### Valgrind

Two workflows run what this domain builds under Valgrind, Linux only. An
error fails the shard that met it.

| Workflow | Tool | Shards |
|---|---|---|
| `memcheck.yml`, every commit to main and every pull request | memcheck | `native::conformance`'s native set built as `stencil-debug`, `llvm-debug` and `llvm-release`; `agreement::` and `at_scale::`; `e2e::`; `llvm::` and `stencil::`; every other module but `float_parity` and `differential`; `buri-rt-tests`, with `paint::` at opt-level 0 on arm64 |
| `memcheck.yml`'s `races`, every commit to main and every pull request | helgrind | `fan_out::`, `at_scale::fan_outs_of_every_width`, `started::`, `actor_scoped::`, `headless_timers::`, `test_processes::` and the two `e2e::` rows whose server workers and websockets wake on another thread; `agreement::`; `buri-rt-tests`'s `rt::`. On stencil and LLVM, x86_64 only |

```
nix develop .#perf -c env BURI_MEMCHECK=/tmp/memcheck BURI_CONFORMANCE_BUILD=llvm-release \
  cargo test -p buri --features backend-llvm,valgrind --test native -- conformance::the_native_set_passes
nix develop .#perf -c env BURI_HELGRIND=/tmp/helgrind \
  cargo test -p buri --features backend-llvm,valgrind --test native -- agreement::
nix develop .#perf -c cargo run -p buri --features backend-llvm,valgrind --example valgrind -- report /tmp/helgrind
```

- The `valgrind` feature builds a runtime that shows the tools each block and
  lock (design/native/MEMORY.md §8). Without it memcheck sees a few big pages
  and helgrind sees no lock at all.
- `BURI_MEMCHECK` or `BURI_HELGRIND` makes `native/shared.rs` run every
  program the suite built under that tool (`native/valgrind.rs`), with its
  report in `runs/`. `buri` and cargo aren't, but each test process a
  `buri test` starts is: the harness names the tool in `BURI_TEST_RUNNER`,
  which only a `test-hooks` build reads.
  A test that starts a program itself takes its command from `shared::program`.
  Runs that count a program's instructions don't, and run it bare.
- `BURI_CONFORMANCE_BUILD` is `stencil` (the default), `llvm-debug` or
  `llvm-release`.
- `report` writes one report per distinct error to `errors/`, prints them,
  adds them to the job's summary, and exits 1 if there was an error. An error
  is its kind and its first named frame past the allocator, so one bug reached
  by many programs is one report.
- Valgrind's errors never set a program's exit status, so a test that fails
  under a tool failed on its own. `failed` writes it up as its own report,
  `memcheck: test failed: <test> (<build>)`, from the step's output.
- Memcheck: a definite leak is an error, except in the runtime's unit tests,
  some of which leave a block behind on purpose. `native/memcheck.supp` holds
  the suppressions, each with its reason.
- Memcheck runs without `--track-origins`, which slows it most. A program that
  meets an uninitialised value runs again with it, as `<run>.origins`, so the
  report says where the value came from. A server can't run again, so it
  tracks origins from the start.
- Helgrind: a race with an access in tokio, `std`'s threads, locks and
  channels, or musl's `malloc` and threads is ordered by code helgrind can't
  see, and `report` drops it. `valgrind.rs`'s `UNSEEN` lists each with its
  reason. So does a race on a static in `CACHES`, where a crate caches a
  value in an atomic, matched by the address's data symbol.
- The runtime's unit tests run with `BURI_B9_PARKED=1000`: ten thousand
  parked tasks' stacks are more address space than Valgrind gives a program.
- arm64 runs the runtime's `paint::` tests at opt-level 0. At the tests'
  usual opt-level 1, LLVM selects with `csel` on a field that is unset, such
  as an empty `Option`'s payload, where the other operand already fixes the
  answer. Memcheck marks the result unset, and in `paint::` that spreads
  through taffy's layout and tiny-skia's raster: 645 reports at 114 sites,
  none of them a bug. At opt-level 0 there are none, but the tests take about
  five times as long, so the other tests stay at opt-level 1.
  `memcheck.supp`'s `tokio-wheel-debug-assert-arm64` is the one such site
  outside `paint::`.

A memcheck run takes about ten minutes and a race run a few, most of each
the build.

### The five-minute budget

The whole verification bar runs in **under five minutes**. That is a policy: a
change that pushes it over owes either an optimization that brings it back or a
written justification beside the change. **Coverage never pays for it** — the
way back under the line is faster mechanics, never running less — and **the
number is measured, not asserted**, so a change that touches this suite's cost
reports the bar's wall time against the budget in its verification section.

The bar is this sequence:

```
cargo nextest run --workspace --exclude website --exclude buri-llvm && cargo test -p buri --doc
cargo test -p buri-llvm --lib
cargo test -p buri --features backend-llvm --test native -- llvm:: agreement:: e2e::
cargo test -p buri --features backend-llvm --test fuzz
cargo bench  -p buri --bench compiler --profile validate -- --validate
cargo clippy --workspace --exclude buri-llvm --all-targets -- -D warnings
cargo clippy -p buri -- -D warnings
cargo clippy -p buri-llvm -p buri --all-targets --features buri/backend-llvm -- -D warnings
```

Any clippy warning fails, as it does in CI.

`LLVM_SYS_211_PREFIX` has to be set for the three feature lines and for the
last clippy. On a quiet ten-core M-series mac it is 122 s warm and 176 s after
a `cli/src` edit, which is the column that matters because it is the loop.

**The first line's numbers, 2026-10-06.** From a fresh target directory with no
compiler cache, at load 11–25, the build took 52–71 s and the nextest half
157 s. The build takes about 30 s more when `cli/build.rs` can't reuse a runtime
archive from `~/.buri`. With the tests and the kept stores warm, the nextest
half takes 96–122 s and about 560 CPU-seconds. Before `design/PERFORMANCE.md`
§6.35, a quiet machine measured 116 s and 224 s. **Run cargo from `nix
develop`.** Its cargo doesn't set `DYLD_LIBRARY_PATH`, which slows every
process start under cargo by 30–130 ms.

Most of the remaining CPU is the `buri` processes the tests start and the
linker tools they call (§6.21). On a busy machine, check a change by its
instructions retired rather than its wall time: one run per side reads to
within about 1% (`design/PERFORMANCE.md` §8).

**Why the feature leg is three lines rather than one.** A plain
`cargo test -p buri --features backend-llvm` runs 917 tests, and 843 of them are
what the first line just ran, with the same code, to the same answer. The delta
is 74 tests by name — fifteen `backend::llvm` unit tests and the 59 in
`native::llvm` — plus three suites whose existing tests do more work under the
feature: `native::agreement` and the whole `fuzz` binary each keep a `NATIVES`
table that gains an `llvm` row, and `native::e2e` builds its whole programs with
whichever native backend the toolchain has. Running those five selections
instead of the other 788 is **dedup, not less coverage**.

It is only dedup while the delta stays where we say it is, so that is a test.
`language::corpus::the_llvm_feature_is_confined_to_the_files_the_bar_names`
reads every `.rs` file under `cli/src` and `cli/tests` and fails if a
`cfg(feature = "backend-llvm")` appears outside those files. One hole it cannot
cover: `backend::select` answers with LLVM for a *native release* build, so a
test driving one through the CLI would differ under the feature with no `cfg` of
its own. Every `--release` in the suite today builds a `platform: "node"` output,
and `native_ready` rejects `Js` before anything reaches `select`. A change that
adds a native `--release` test owes this paragraph a second look —
`compiler::backend::a_release_refusal_names_the_profile_rather_than_the_platform`
takes it today, asking `build::actions::native_gap` for the host's own target
under `Profile::Release` and asserting both answers.
`build::work_counts::a_native_release_test_run_does_the_pinned_work` is one
such test: without the feature it holds the refusal, so only a feature build of
`--test build` runs its scenarios.

**CI is not this.** CI runs everything under both feature sets, on both hosts.
The sequence above is the local edit loop. One line of it *is* CI's: the
validation gate runs under `--profile validate` there too, which is what the
root `Cargo.toml` declares that profile for.

## Why each shape exists

**The conformance repository** is ordinary Buri. Its packages are libraries
whose `test/` directories hold `test "..." { ... }` declarations, so each case
exercises the whole pipeline — parse, check, monomorphize, emit, minify, run —
and asserts on a value rather than on an exit code. `lib/canary` keeps the suite
honest: `conformance_suite_can_fail` rewrites a constant in it and asserts the
runner notices.

**Rejection and abort corpora** cover what assertions cannot. A program that
must not compile has no runtime to assert in, and nothing can catch an abort —
the language has no `catch` — so both get a harness that compiles or runs the
program and checks the diagnostic. Each file carries its expectation on its
first line:

```buri
// EXPECT: may not be discarded      (tests/reject)
// CRASH: division by zero           (tests/crash)
```

A reject case is a directory, carrying a second and much stricter expectation:

```
cli/tests/reject/non_exhaustive_match/
  main.buri       the program
  expected.txt    the diagnostics, exactly as a terminal shows them
  expected.json   the same, as `--error-format=json` emits them
```

The `// EXPECT:` line says what the case is *about*. The two recorded files pin
what a user actually reads: span, carets, notes, the order of several
diagnostics, every word of the prose. A reworded message changes the product, so
it should turn up as a diff somebody looks at rather than pass because a
substring survived. After a deliberate change:

```
BURI_BLESS=1 cargo test -p buri --test language conformance::rejected_programs
```

The JSON file also enforces the four-part contract: **every diagnostic must
carry a `fix`**, and the harness fails the case if one does not. The one
exception is a diagnostic whose `expected` and `actual` lines already are the
edit — `type-mismatch` — and `harness::is_a_diagnostic_with_no_fix` names it,
so the exemption is a list somebody reads rather than a hole.

**The formatting corpus** is a directory per decision the formatter makes,
holding an `input.buri` somebody might have typed and the one `expected.buri` it
is allowed to produce. There is no third file, because there is nothing to
configure. `formatting.rs` also holds every output to being a fixed point, to
keeping the comments and tokens it was given, and to fitting the margin — the
last except in the `width_*` cases, named for the atoms that cannot break. A
`NOTES.md` beside a case marks a shape that is pinned rather than endorsed.

```
BURI_BLESS=1 cargo test -p buri --test formatting
```

A case named `textproto_*` is a build file rather than source. `buri format` has
two printers and this corpus pins both, and
`every_checked_in_build_file_is_formatted` holds the repository's own two
hundred `BUILD.buri` and `REPO.buri` files to what the second one prints.

A case named `recovery_*` is source with a **syntax error** in it, and it pins
what the formatter does about that: the declaration the parser could not read
comes back byte for byte, and everything around it gets laid out. Every other
case's input has to parse, and the harness says so rather than quietly
formatting a broken file. The four claims hold for these too. The output is a
fixed point. It keeps every comment and token. It carries the same number of
syntax errors as its input, with every region byte for byte what was written.
And every line the formatter *laid out* fits the margin.

This corpus sits outside the repository-wide walkers on purpose: an
`input.buri` is misformatted deliberately.

**The generated corpora** are the same bargain at three orders of magnitude, and
a program writes them. `formatting/generated/` holds a thousand `recovery_*`
pairs, `checking/` seven hundred sources with the page the front end prints for
each, and `linting/` six hundred lint fixtures with the findings they still
draw. `harness/pinned.rs` samples all three from `harness/mutation.rs`'s
population, one case per **coverage cell**: the mutation kind, the delimiter
open at the site, the declaration around it, what opened that delimiter, and the
tokens either side. A cell keeps at most two, and the smallest seed that
exhibits it wins.

Every one of them regenerates, and each suite has the test that says so: run the
sampler again from the same seed over the same sources and it chooses exactly
the checked-in cases and writes exactly their bytes. Blessing is therefore
idempotent, and one command regenerates all three:

```
BURI_BLESS=1 cargo test -p buri --test formatting --test checking --test linting
```

One constant per suite holds the count — `GENERATED_TOTAL` and `TOTAL` — so
scaling the corpus is a number and a bless.

**The growth corpus** catches a value copied where it should grow in place.
Each `growth/case_NNN.buri` grows a list, a string, or a record holding a
list through one mix of the shapes ownership bugs came from:

- `foldCtx`, `foldResultCtx`, a loop, plain recursion, or `mapCtx`, alone or
  one nested in another;
- a bare, tuple, record, nested record or enum-wrapped accumulator, or a
  record growing a second list beside the value;
- a destructuring `let`, a field read, or a `match`, with or without an
  aliasing `let`;
- helpers small enough to inline or not, that read the value, directly or
  through a closure, or push onto it;
- one push a step, two, or a `concat`, of numbers, literal strings, built
  strings, or records holding built strings;
- an early stop or a `?`;
- a half kept and read again after the rest is grown from it.

The header pins what it prints and how many blocks it may allocate:

```buri
// value=Text acc=Pair access=Match pusher=Twice reader=None alias=true inner=Fold ...
// expect: 400 400 1601 bbcccccc abbbbccc 327483
// blocks: 60
```

The generator computes both. It runs the same steps over Rust values for the
line. The bound allows a few blocks per doubling of each value, plus one for
every element or closure a step builds. A push that copies costs a block per
push, which puts a case hundreds over.
`native::growth` runs the cases twenty to a program, on JavaScript for the
output and on each native backend for the output, the bound and the heap
check. A program over its bound rebuilds each case alone and names the ones
over theirs.

The files regenerate from `SEED` in `native/growth.rs`, and
`the_checked_in_cases_are_up_to_date` fails when they drift:

```
BURI_BLESS=1 cargo test -p buri --test native growth::the_checked_in_cases_are_up_to_date
```

To add a shape, add a variant to a dimension in `growth/generator.rs`, teach
`source` to write it and `run` to model it, and bless. To add cases, raise
`COUNT` and `BATCHES` together. A case that fails gets reduced to its own test
in `ownership.rs` or `fields.rs`, naming the seed and case number.

**The fuzz corpus** is the one corpus nobody wrote. A search found every case in
it, minimised it, and wrote it down so the finding cannot be lost:

```
cli/tests/fuzz/generated_derive_with_an_empty_trait_list/
  CASE.textproto      doc, which property failed, and whether it is still open
  input.params        the minimised input — `input.buri` for the five
                      properties whose input is source
```

`status` is what lets a fuzzer live in a suite that has to stay green. `FIXED`
is the ordinary regression: the property must hold. `OPEN` is the reverse — the
property must **still** fail — so the day somebody fixes it the suite fails and
says to move the case to `FIXED`. The searches skip a finding whose signature
the corpus already holds, so an open bug does not hide every bug behind it.

```
BURI_FUZZ_SECONDS=600 cargo test -p buri --test fuzz     # soak
BURI_FUZZ_RECORD=1 …                                     # write findings down
```

Recording is opt-in because nothing else here writes into a checked-in tree.

**The generated matches** are programs a seeded generator wrote, checked in
with the output each must print:

```
cli/tests/matches/batch_00/
  main.buri       sixteen functions, one `match` each, and a `main` calling them
  expected.out    what the generator's model says each call prints
```

`native/matches/generate.rs` draws enums with tuple and record payloads,
structs, tuples, lists, `Option` and `Result`, then draws patterns from the
values each function gets called with. So several arms land on one variant,
literals sit beside bound fields, guards pass for one call and fail for the
next, and `..` and `@` and `|` turn up throughout. Scrutinees come in directly,
through a generic helper, or built by a lambda whose type is only inferred.
Strings and lists are built on the heap half the time. The generator works out
which arm each call takes and drops any arm its own usefulness check calls
unreachable, so every program should compile and print exactly
`expected.out`.

`native::matches` runs each program on JavaScript and every native backend,
under the heap check. Each backend must print `expected.out`, exit 0 and leak
nothing. A second test regenerates the corpus from the recorded seed and fails
if the files drifted.

```
BURI_BLESS=1 cargo test -p buri --test native matches::                # rewrite the corpus
BURI_MATCHES_SEED=7 BURI_MATCHES_BATCHES=200 \
  cargo test -p buri --test native matches::generated                   # a sweep, written nowhere
```

To grow the checked-in set, raise `BATCHES` in `generate.rs` and bless. A
sweep runs the same checks over programs the corpus doesn't hold. When one
fails, rerun its batch with the same seed, shrink it by hand, and check it in
as an ordinary conformance or native test.

**The repository corpus** exists because the two corpora above cannot hold a
build-system test. A reject case is synthesised as a single-package binary with
no dependencies, so nothing in it can express `missing-dependency`, `circular-dependency`,
`visibility-violation`, or a tag conflict. A case there is a repository instead:

```
cli/tests/repositories/build-files/missing_dep/
  CASE.textproto      the manifest
  repo/               the repository, copied into a scratch tree and run in
  expected/lint.txt   what the CLI printed, recorded
```

The manifest is textproto, read by the toolchain's own parser. It deliberately
does *not* end in `.buri`: only the tree under `repo/` is a Buri repository.

```
doc:  "one line saying what the case is about"
not_a_repository: true
run  { args: ["lint", "//cmd/app"]  exit: 1  golden: "lint.txt" }
run  { args: ["build"]  exit: 0  cwd: "lib/money" }
edit { file: "cmd/app/BUILD.buri"  replace: "..."  with: "..." }
move { from: "lib/a/input.txt"  to: "input.txt.away" }
file { path: "cmd/f/main.buri"  golden: "formatted.buri" }
path { path: ".buri/out"  exists: false }
path { path: "out"  symlink: ".buri/out/node" }
```

`not_a_repository` says the tree under `repo/` has no `REPO.buri` on purpose.
Only the `init_*` cases declare it: `buri init` refuses at a `REPO.buri` and
anywhere inside one, so its subject is a directory that is not a repository
yet. Every other case is held to having a root.

`cwd` runs the command from a directory inside the repository, which is the only
way to ask what a command with no target operates on. `path` covers the commands
whose contract is about what they leave on disk rather than what they print:
`clean --outputs` and the `out/` symlink say almost nothing, and an exit code
cannot tell a cache that survived from one that was deleted and rebuilt. Exactly
one expectation per `path` step, and like `exit` it is never inferred.

`move` renames a file inside the scratch copy. Moving one away and back takes
it out of the repository and restores it byte for byte, which an `edit` can't.

`exit` is hand-written and required. Only prose gets blessed, so blessing can
rewrite what a diagnostic *says* and can never quietly turn a rejection into an
acceptance — a flipped exit code fails a `BURI_BLESS=1` run too.

Steps run in order against one scratch copy, so a case shows a rule firing and
then shows that the fix the diagnostic printed actually works. **Every case that
must stay clean ends with the edit that makes it fire.** `visibility_skips` is
the shape to copy: a private library reached by its own test suite and its
co-located binary, clean, and then one edge from outside.

Goldens stay path-stable without scrubbing, because every file enters the source
map under a repository-relative name. So `--> cmd/app/main.buri:9:6` in a
recorded file is also a path you can open.

A case about *the machine this toolchain is not* cannot write the variant down,
because `linux-x86_64` is a cross target on a mac and the host on a Linux
runner. Such a case writes a placeholder instead:

```
run { args: ["build", "//cmd/native", "--output=native/{{CROSS_VARIANT}}"] exit: 1  host: LINUX }
path { path: ".buri/out/native/{{CROSS_VARIANT}}/cmd/native/native"  exists: false  host: LINUX }
{ platform: "native", variant: "{{CROSS_VARIANT}}" },   # in a BUILD.buri fixture
error: no native artifact for {{CROSS_VARIANT}}         # in a golden
```

Any host builds a Linux artifact, but only a mac builds a macOS one. So a cross
build succeeds on a mac and is refused on Linux, and a `run` or `path` step
about it names its host with `host:`. The harness skips it on the other host.

The harness fills placeholders in from a table keyed on the host — `linux-x86_64`
on a mac, `macos-x86_64` on Linux. `{{HOST_VARIANT}}` is the machine's own. It
fills them in the fixtures it copies into the scratch tree, in the manifest's
own strings, and in reverse on the way back out. So blessing on either machine
writes the same file. The two hosts' spellings are the same width on purpose: a
caret run is as wide as the line it underlines. The harness substitutes only the
facts a case actually names, so every other case's goldens come back byte for
byte. It also reads every golden for placeholders, so a stale one fails on both
hosts, even when only the other host's run compares it.

**The incrementality suite** reads `buri build --explain`, which prints one line
per action with its key and whether the cache served it. It compares keys
between two states of one tree and never records them, because a key includes
the toolchain version and a recorded one would move on every release.

**The monorepo scenarios** pin each reason one user repository's
`buri test //...` once took 494 s cold and 374 s after a comment edit. It had
142k lines, 82 suites and 2,224 tests. Each row is a test that fails if its
cause comes back:

| What was slow | Test |
|---|---|
| A comment edit changed every key, so every suite re-ran | `scheduling::only_an_edit_that_can_change_behaviour_re_runs_a_suite`, `monorepo::a_comment_edit_to_the_shared_library_re_runs_no_passing_suite` |
| A warm run rebuilt the failing suites | `monorepo::a_warm_run_builds_nothing_and_runs_only_the_failures` |
| A failing native suite was relinked to run again | `incrementality::a_failing_suite_runs_again_without_being_built_again`, `…failing_suites_that_shared_a_binary_run_in_it_again` |
| A failing JavaScript suite was emitted again | `incrementality::a_failing_javascript_suite_runs_again_without_being_built_again` |
| A suite that did not compile was checked again | `incrementality::a_suite_that_does_not_compile_says_so_again_without_being_checked` |
| Every generator ran, whatever the targets | `repositories/generators/only_the_generators_a_command_reads`, `monorepo::an_edit_to_a_generators_input_re_runs_only_the_suite_that_reads_it` |
| Suites built and ran one at a time | `scheduling::two_suites_run_side_by_side`, `…suites_linked_and_run_side_by_side_all_start` |
| One broken or painting suite split the batch | `scheduling::a_broken_suite_leaves_the_others_batched`, `incrementality::a_suite_that_paints_shares_a_binary_with_those_that_do_not` |
| A batched binary re-ran per failing block | `repositories/testing/a_batched_suite_that_fails_and_dies` |
| A long JavaScript suite ran in one process | `repositories/testing/a_long_javascript_suite` |
| Every link started the C driver | `monorepo::links_after_the_first_do_not_start_the_c_driver` |
| Every link copied the runtime archive | `incrementality::a_link_directory_costs_no_more_disk_than_the_cache` |
| The toolchain was named by hashing its executable | `hermeticity::the_toolchain_is_named_by_its_linker_id` |
| Equal contexts got their own copies of the code | `instances::equal_contexts_share_one_copy_of_the_code_they_reach` |
| Every unit emitted its own drop glue | `native::stencil::shared_glue_is_kept_once_per_program_on_elf` |
| The standard library was checked per suite, front ends ran in turn, generator rules ran in turn, and the compiler was slower per line | `repositories::monorepo_test_budget` (`BURI_PERF`) |

**The golden transcript** catches a backend that produces a *different* answer
rather than no answer, on the one path no assertion inside a program can reach:
what a whole program prints on its way out. It is one line, so it lives as a
literal in the test rather than in a file — a change to what `//cmd/web` prints
should be read in the diff, not blessed.

**The emitted-JavaScript corpus** is the only suite that looks at the output
rather than the answer. Every other suite here is blind to an optimisation by
construction: removing an allocation, a call frame or a redundant test changes
no value anywhere. Each case is one small program exercising one construct:

```
cli/tests/golden_javascript/enum_match/
  main.buri       the program
  expected.mjs    the generated code, with the runtime removed
  expected.out    what it prints
cli/tests/golden_javascript/sizes.txt   release artifact sizes, whole corpus, one file
```

The runtime comes out because it is the same thousand lines in every case. What
is left is exactly what the backend produced, with debug names, so the diff
reads well. `sizes.txt` is one file rather than one number per case, so a
change's size effect shows up as a single diff. Each case must be smaller in
release than in debug, and each runs in both build modes and must print the same
bytes.

**`expected.out` is recorded once and never re-recorded.** `expected.mjs`
records *how* a program compiles and is meant to move with every pass.
`expected.out` claims what it *computes*, and no pass may move it. So
`BURI_BLESS=1` writes it when it is missing and refuses to overwrite it
afterwards; to change one deliberately, delete it and re-record. A
parallel-move optimisation in the tail-call rebinding once read a parameter
after overwriting it, turning a sum of `5050` into `4950`, and this corpus was
the only thing that saw it.

```
BURI_BLESS=1 cargo test -p buri --test language golden_javascript::
```

Blessing without reading the diff is the one way this suite proves nothing.

## Properties pinned outside the corpora

`language/conformance.rs` also holds the checks about the toolchain rather than
the language:

- **Tail calls run in constant stack on V8.** Ten million bounces through a
  self-recursive function and a mutually recursive pair, on an engine with no
  native proper tail calls.
- **`--release` and `--debug` agree.** Mangling, dead code elimination, constant
  folding and runtime tree-shaking may not change what a program computes or
  prints. The whole conformance suite runs both ways and has to pass the same
  number of assertions, and the monorepo's binary has to print the same bytes.
  The release artifact also has to be *smaller*.
- **Builds are reproducible.** Copy the worked monorepo to two directories,
  build it in each, and the output is byte-identical.
- **The cache cannot serve a stale answer.** Build, edit, rebuild, and check the
  program's *behaviour* changed. Then revert and check the original entry comes
  back.
- **Exit codes distinguish bad code from a bad invocation**, which is the
  distinction CLI.md draws between 1 and 2.
- **`format --check` reports without rewriting**, and formatting is a fixed
  point.

It also holds **the driven modules**, which are the top of what a page and a
worker can be asked. No `buri` command runs either — a worker is called by its
platform and a page needs a document — so these build the artifact and then do
what the platform does: import the worker's default export and hand `fetch` a
real `Request`, or import the page's module on top of a document holding what
the worker sent. `DOCUMENT_DOUBLE` is that document, shared by every row that
needs one: it parses the way a browser parses — one run of text per run,
entities read back, an element left open unless HTML says it holds nothing — and
counts every node the page asks it for, so "the page built nothing" is a number.
`a_resumed_page_takes_the_markup_a_browser_would_have_handed_it` perturbs that
markup one way per scenario, which is how one build asks fourteen questions.

A real browser is not here, for `design/native/DECISIONS.md`'s reason — nothing
in this repository can pin a Chromium build. The double is checked against one
by hand instead: serve the worker's document with the page's module beside it and
run `chrome-headless-shell --dump-dom` over it. That is what found the empty
`class` and `style` attributes a resume used to write.

`native/agreement.rs` is the one such check outside `language/conformance.rs`,
and it is about the *pair* of backends. It compiles a single `.buri` source
through `actions::prepare_for_js` or `prepare_for_native` and `backend::select` twice — JavaScript under `bun`,
native through the copy-and-patch backend or LLVM and `cc` — then compares the
two outputs byte for byte. Every row of `design/native/VALUE-MODEL.md` §12 is a
`#[test]`, so a failure names the row, and
`every_row_of_the_table_names_a_test_that_exists` fails on a row whose test is
missing. A row the native surface cannot reach yet gets a gap test naming the
missing intrinsic *and* an `#[ignore]`d agreement test beside it, so neither can
rot alone. It skips with a printed reason where `native_ready` is false or no
JavaScript engine is on the path. A backend with no seat on this *host* is left
out of the row by name and by reason, from `stencil_host::unavailable_reason`, so the
rows light up the day the seat lands.

Every `.js` and `.mjs` file `buri` writes to a scratch repository's
`.buri/out` must parse. `Scratch` checks this when it drops
(`harness/js_syntax.rs`), so a test that builds a module and never runs it
still fails on a syntax error. A release worker's `fetch.mjs` didn't parse for
a month before this check existed. One `node` process parses every file of a
test, and a missing `node` fails the test.
