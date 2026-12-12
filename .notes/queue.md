# Work queue

Ordered by the standing priority: bugs and planned issues, then Valgrind, then coverage, then performance. Lower-tier work waits here, and no agent is started for it while higher-tier work is in flight.

## Running
- **Performance:** field moves in `crates/middle`.
- **Bug:** the rc use-after-free fix.
- **Performance:** runtime-map (single-descent `core/map` changes, `map.pop`).
- **Status:** a status measurement.

## Waiting on the user
- Should the coverage gate count uncovered branches instead of the total percentage?

## Done
- Coverage phase 1 for stencil and LLVM (merged to main; stencil and llvm commits).
- Same-name top-level declaration is an error (404aa2f6a); an unreachable match arm is always an error (73d492c4c).
- `Style` literals extracted only where a style reaches a UI node (bc652b02b, 94b6805ff).
- In-process loader phases 2-3 and follow-ups (through eb86a91f4).
- Valgrind excluded packages (067a2dc20).
- Coverage of docs (e08bc82d9, 2cce04ce4), stdlib MC/DC (e9273fbba, 9b5cf3b82), `cli/test` (9b5cf3b82), `language_server` (b862ae299) and middle phase 4 (c71cf7fc3).

## Queued (start only when no higher-tier work is waiting)
- **Suite timing (CLAUDE.md 5-minute rule):** idle full-speed run in /tmp/buri-stencil. Queued (agent ended).
- **Coverage CI speed:** `nix develop` costs 1.5–2.4 min per coverage job before cargo starts; add a nix store cache. Two tests take ~4 min each on arm64 under the instrumented debug buri (`repositories::test_suites`, `stencil::a_runaway_recursion_faults_at_the_guard`) and set the critical path; make them faster before adding shards.
- **Coverage/tests:** recreate the cachegrind `run/printer` workload (2000 structs plus derives printed once, in its own repo under cli/benches/instructions/printer/) and a parser-errors workload, then bless only their lines from a CI branch run. The first attempt was lost when its worktree was removed.
- **Coverage:** Guard reduction phases 12–13: minted function index for `Program::funcs` (typed table first, then ir). See `.notes/handoff/guard-reduction.md` Next.
- **Coverage:** next phases per .notes/handoff/compiler-coverage.md (syntax, js, semantics; stencil, `language_server` and middle are done or running). Raise coverage toward 100%, starting with the compiler and type checker (syntax, semantics, middle, backends), then the rest of the CLI (lint, format, LSP and so on), plus stdlib MC/DC, with generated, checked-in end-to-end tests. The invariant helper landed (f136f6195, 2026-10-11 11:10 AM); start these once the bug-tier agents (bounds, language decisions, styles, reset) free slots.
  - Decided 2026-10-11 for the next build-driver phase (build-coverage-4 merged as c0ff3d88c):
    - Delete `Backend::forks_read_shared_mask` and the `WithRuntime` wrapper use (touches stencil, llvm, js).
    - The held-cache-lock test waits 10 s by design, which adds suite time. Make the wait shorter or event-driven, without timing flakiness.
    - The 27 sides still uncovered are listed in .notes/handoff/build-coverage-4.md.
  - Signature help's module-scope fallback (from 7d712b134) no test reaches; it was rewritten without `let`-`else` to pass the gate. Either reach it with an e2e test or turn it into an `invariant`.
- **Coverage:** language_server coverage phase 4: try the reachable gaps listed in .notes/handoff/coverage-language-server.md: a code action when `buri gen` has nothing to write, more than 8 cached queries, a query on a file no rule claims, and completion after a receiver in an unknown file. It's at 90.09% after a35e245eb.
- **Performance:** split release machine code with use-list order preserved (§6.78; needs a C++ shim).
- **Performance:** the first edit after a cold run in a 10× repo still launches 2 (part of the work_counts agent's queue).
- **Performance: Map read-modify-write compiler optimization, phase 2.** Fresh agent reads .notes/handoff/map-rmw.md (pop fix ae03ed192 landed 2026-11-10). Waits until priority-1 work (#332 drawing, incoming bugs) is done.
- **Workspace nextest is over 5 minutes:** 301 s of tests plus about 45 s of build (invariant-helper agent, 2026-10-11). Tell the user and suggest compiler or runtime speedups first; this belongs to the standing test-time hunt.
- **Performance: shared compiled stdlib across tests.** Each e2e test is a fresh `buri` process in its own cold `.buri/cache`, so it re-checks the stdlib (§6.28: 3–11% of CPU in recovery, checking and fuzz tests) and re-generates its objects. Estimated over 2 hours (user asked, 2026-10-11): sharing the cache changes the `N cached` counts recorded in golden reports, and an on-disk checked-stdlib snapshot needs serialization. Design first.
- **Semantics test-only code:** move into tests (user decision 2026-10-12, "move into tests if possible"): the two `ws`-is-`None` checks and the language server's `Scope::Files` path. Start after the semantics bugs agent finishes.
- **arm64 Memcheck:** decided 2026-10-12 to leave the arm64 runtime tests out of Memcheck for now. Revisit later.
- **Root library testing label `///testing`:** user said leave it for now.
- **Coverage, weakest areas:** cli/documentation 62.9%, cli/serve+watch 60.7%, cli/run 72.7%, crates/docs 79.9%, cli/lint 83.2%, cli/other 86.1%. Also syntax (25 gaps), stencil phase 7, and language_server phase 3.
- Typed IR instruction for `parallel` (multi-phase, crosses middle/llvm/js/stencil): removes rtcall.rs step and last_closure guards and glue.rs element guards — see phase 42 notes.
- Stdlib MC/DC: a test hook that makes `scopeBeside` true under `TestTasks` (touches crates/js) to show core/tasks' 33 remaining conditions — after typed-parallel phase 46 lands.
- **Performance: test builds.** 463 units have the same name in several test groups but give slightly different code per group, about 3.9B instructions or ~12% of test-build codegen. Make their code the same in every group so the existing codegen-key sharing catches them. A cache of identical output was measured at only 0.33% and dropped (2026-12-11).
- **Performance: open-coded unique splice and open-coded `replaceAt`.** An IR uniqueness check, LLVM and stencil emission, and a slow path. Start after runtime-map.
- **Performance:** rc.rs "types walked for counts" grows quadratically.
- **Performance: "other" phase.** Cache writes and keys, and the `island_now` scan cost; see ~/.buri-perf/other-floor-2026-12-10.md.
- **Performance:** the shared-parts e2e patch.
- **Performance:** shrink the bundled lld.
- **Performance:** the x86 primes `jo`.
- **Performance: field moves.** `s.queue.pop(ctx)` followed by reads of other fields of `s` keeps the inner value shared, so every pop copies. dijkstra written that way measured 4,363B instructions in release, 27× the destructured form.
- **Performance, JS: match tuple bindings.** A binding from a `match` tuple pattern gets `$share`d and copied (`match (h.pop(ctx)) { (.Some(x), rest) => … }`); `let (found, rest) = …` doesn't.
- **Goals drift:** main reads dev-codegen instructions +0.55% against the +0.6% local limit; find what drifted. The per-line figure counts stdlib lines, so shortening the stdlib raises it.
- **Performance, JS: core/map values always copy.** JS `core/map` splices copy by design (rc.rs `TAKEN_NATIVELY` has the map splice rows; JS has none), so a matched node's payloads get `$share`d and every value taken out of a map is shared. `map.groupBy` on JS copies each group on every push: 4,000 items into 4 keys copy 2.86M elements. Needs map splice rows for the sharing branch in `crates/middle/.../rc.rs` and `$u` checks in runtime.js's `$map_*` splices.
