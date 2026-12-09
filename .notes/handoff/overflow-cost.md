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

Not landed. Branch `overflow-cost`, worktree `/private/tmp/buri-overflow-cost`.

- PR #480 failed coverage: an always-true `slots.len() == 2` test in `bind_entry_params`. Fixed in 58c83ec49.
- PR #481 failed `instruction counts (x86_64)`: `run/match` 688M → 856M (+24%). Every kernel row fell (matmul −42%, queens −16%) and arm64 passed.

Why `run/match` rose on x86_64:
- Merged aborts make `run` small enough to inline into `main`. There `i` starts at 0, so InstCombine turns `i % 13` and the others into `urem`.
- Codegen's LSR (x86 only) then rewrites those `urem`s as IV users and moves all five, with their `mulq`, into the loop header. They now run on every iteration, not just in their `match` arm.
- Check it with `llc -O2 -mtriple=x86_64-unknown-linux-gnu` on the program's post-O2 IR, then again with `-disable-lsr`. The header goes from 6 `mulq` to 2.
- A `freeze` on the `urem` operand doesn't help. `canon-freeze` runs just before LSR and moves the freeze to the IV's start.
- Next to try: hide div/rem-by-constant operands from LSR with an op SCEV can't see through and codegen's IR passes don't fold. Or find what makes x86's LSR cost model accept this.

Left for a next phase:
- Tighten `kernel/*` and `kernel-dev/*` rows in `cli/benches/instructions/baseline.txt` from the land PR's `instructions-baseline` artifact (x86_64) and the buri-goals VM (arm64). Never raise.
- `DOT_BOUND` sits at 15.5, not 10.5: the checked multiply (4 instructions on arm64) and checked add are required. Two more instructions an element are block layout (`b` over the default arm) and an IV copy.
- Dev (stencil) kernels are untouched.
