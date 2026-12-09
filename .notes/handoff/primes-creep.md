# Primes and creeping rows

| Row | Before | Now |
|---|---:|---:|
| aarch64 kernel/primes | 986M | 806M |
| x86_64 kernel/primes | 1.433B | 1.433B |
| aarch64 run-dev/kvstore | 782.5M (row 776.3M) | unchanged |
| x86_64 run/tree | 1192.4M (row 1176.6M) | unchanged |

- `target.rs` `squares_by_magnitude`: aarch64 only, before the pipeline. `llvm.smul.with.overflow(x, x)` becomes `mul nsw` plus `abs(x) >u isqrt(iN::MAX)`. The range LLVM learns from it drops the `d + 2` check too: 11 to 9 instructions a step.
- `hide_from_strength_reduction` also hides the compare of a conditional branch to an `unreachable`-ending block when it compares a counter to a constant. In the real build, LSR otherwise made a second counter (10 a step). `llc` on dumped IR doesn't show it: use-list order differs after reparsing.
- x86_64: `imul; jo` is already one extra instruction, and the magnitude compare costs a shift more (the DAG turns a compare against a 64-bit constant into `shr`). Dropping the `jo` needs a nonlinear range proof. CVP can't narrow the `urem` either: LVI loses `n`'s range through the inner loop.
- Guard: `cli/tests/native/checked_squares.rs`. Aborts at roots 3037000500 and 12 (`I8`) and at the minimum, and `STEP_BOUND` 9.5 on LLVM (was 11.08, now 9.04).
- Raw `llvm_sys` and no profile gate, so the merged branch coverage sees no untaken branch.

Creep causes, neither contained:

- x86_64 `run/tree` +15.7M: 9d31f9c0a's checks, about 6 a node (`d - 1`, `v * 2`, two in `sum`, one in `depth`), 2.62M nodes. All can overflow.
- `run-dev/kvstore` +6.4M: ab1d08913 (inline single-use only at its call, callees first; dev codegen -12%). `start` and `step` in `libs/replica/cluster` stopped being inlined, `compactAll`, `observations`, `recover` started. Soak binaries at ab1d08913^ and ab1d08913 measure 801.6M and 808.0M retired. The rest: land/overflow about +1.2M, overflow-cost +0.2M.
