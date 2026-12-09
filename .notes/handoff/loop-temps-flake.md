# Instruction counts taken inside the child

`loop_temps::a_loop_keeps_registers_only_from_its_own_arithmetic` failed a landing at 5,301.07 against its bound of 5,301.0. Under a parallel `cargo build -j 12` at load 15, 1.9% of its measurements read over the bound. Now under 0.01% do, and none did in 25 passes of every counted test under load.

## Cause

macOS has no user-only instruction count without root. XNU keeps one per level, but gives user space only the split of time (`bsd/kern/sys_recount.c`), and the counters can't be read from user mode. So each count still holds the kernel's work inside the program: page faults, system calls, interrupts and preemptions. That work only adds, and it grows with load.

- On an efficiency core a round read 5,301.8, against 5,300.3 on a performance core. A new process starts on an efficiency core and moves once, which costs about 14 k when it lands mid-count.
- Interrupts add about 1 to 3 k per millisecond under load, so the fewest of 3 runs still often carried some.

## Landed

- `cli/tests/harness/counted.c` reads `rusage_info_v6`. Before counting, the child asks for `QOS_CLASS_USER_INTERACTIVE` and spins, for at most a second, until a stretch ran on performance cores alone (`ri_pinstructions` equal to `ri_instructions`).
- `counted::fewest` runs a measurement `counted::RUNS` (10) times and keeps the fewest instructions. collection_costs, map_keys, marked, release and snapshot_costs all use it; each used to take its own fewest of 2 or 3.
- `language/sharing.rs` keeps the fewer of two JS launches: its bound is a ratio of about 1 to 16, and each launch costs about 0.35 s.

## Not changed

- No bound or goals row moved.
- `PER_PREEMPTION` stays. Taking it off raised the rate over the bound from 0.1% to 0.7% at 7 runs.
- Linux and CI's virtual machines still count nothing.

## Tried and dropped

- Prefaulting memory through an interposed `mmap`, a real-time thread policy and ten times the rounds: none lowered the spread.
