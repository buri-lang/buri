# Overflow-check cost

Wins back release instructions lost to checked arithmetic (9d31f9c0a). Arm64 release, before checks → with checks → now:

| Kernel | Before | Checked | Now |
|---|---:|---:|---:|
| primes | 730M | 1.087B | 999M |
| queens | 621M | 932M | 756M |
| matmul | 210M | 492.6M | 298M |
| pipeline | 93.7M | 133.4M | 133.6M |

- `emit.rs` `abort_when`: one abort block per function per runtime symbol, with phis for the place.
- `attrs::non_negative`: `range(i64 0, i64::MIN)` on list-count params. `cli/runtime/list.rs` `grown_count` keeps it true for zero-sized elements.
- `target.rs` `freeze_checked_steps`: freezes checked sums feeding a phi, so codegen LSR keeps one counter.

Left for a next phase:
- Tighten `kernel/*` and `kernel-dev/*` rows in `cli/benches/instructions/baseline.txt` from the land PR's `instructions-baseline` artifact (x86_64) and the buri-goals VM (arm64). Never raise.
- `DOT_BOUND` sits at 15.5, not 10.5: the checked multiply (4 instructions on arm64) and checked add are required. Two more instructions an element are block layout (`b` over the default arm) and an IV copy.
- Dev (stencil) kernels are untouched.
