# Overflow-check cost

Wins back release instructions lost to checked arithmetic (9d31f9c0a).

| Row | arm64 before | arm64 now | x86_64 before | x86_64 now |
|---|---:|---:|---:|---:|
| kernel/primes | 1.074B | 986M | 1.433B | 1.433B |
| kernel/queens | 916M | 739M | 1.038B | 876M |
| kernel/matmul | 479M | 284M | 427M | 250M |
| kernel/pipeline | 120M | 120M | 110M | 110M |
| run/match | | | 688M | 583M |

- `emit.rs` `abort_when`: one abort block per function per runtime symbol, with phis for the place.
- `attrs::non_negative`: `range(i64 0, i64::MIN)` on list-count params. `cli/runtime/list.rs` `grown_count` keeps it true for zero-sized elements.
- `target.rs` `hide_from_strength_reduction`: after every pipeline, freezes checked sums feeding a phi, and makes each division by a constant of a loop counter (or counter plus constant, `counter_based`) divide `freeze (add x, 0)`.

The x86_64 `run/match` regression (688M to 856M in PR #481):

- Merged aborts let `run` inline into `main`, so `i % 13` and the others became `urem` of the loop counter.
- SCEVExpander puts any expression computable in a loop in that loop's header. LSR expanded the `urem`s there, so all five ran every step.
- `freeze (add x, 0)` on the dividend hides it from SCEV. A bare `freeze x` doesn't: `canon-freeze` moves a freeze of a counter to the counter's start. ISel folds the `add`.
- Hiding every division cost x86 `run/strings` +1M (`cap / 24`, a trip count), hence the counter-only rule.
- No O0 gate: an untaken `if divisions` guard failed CI coverage in PR #483.
- Guard: `cli/tests/native/counter_remainders.rs`, arm64 instructions a step (23.64 to 23.04, bound 23.35). The x86_64 `run/match` row guards x86.

Pre-existing on main, not this branch: `run-dev/kvstore` 776.3M row vs 782.3M measured, x86_64 `run/tree` 1176.6M row vs 1192.4M.

Left:

- `DOT_BOUND` sits at 15.5: the checked multiply (4 instructions on arm64) and checked add are required.
- Dev (stencil) kernels are untouched.
