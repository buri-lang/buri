# Instruction counts taken inside the child

`loop_temps::a_loop_keeps_registers_only_from_its_own_arithmetic` read 5,296.6 to 5,303.2 under a cold parallel `cargo build` against a bound of 5,301. It failed 11 of 25 runs. The same binary now reads 5,300.2 to 5,300.7, with 0 of 25 failing.

## Cause

`ri_instructions` read after the child exits includes kernel work: exec, dyld, page faults and teardown, about 13 M instructions for a 200-round run. Its kernel share grows with machine load. ASLR also split counts into two levels about 17 k apart.

## Landed

- `cli/tests/harness/counted.c` is built once per test run and loaded into each counted child with `DYLD_INSERT_LIBRARIES`.
  - The child re-execs itself in place with ASLR off.
  - It counts from its constructor to its destructor.
  - It writes "instructions switches" to the file named by `BURI_COUNTED_RECORD`.
- `counted::counted_output(&mut Command)` runs a child this way. Every caller of the old `counted_output(child)` uses it: collection_costs, map_keys, marked, release, snapshot_costs and language/sharing (node and bun honour the library too).
- Linux still reports no count.

## Not changed

- `cli/benches/instructions.rs` still counts from outside. It is a bench, not a test.
- macOS has no user-only instruction counter without root, so counts still include the kernel's share of the program's own page faults and syscalls. The remaining spread is about 0.6 a round.

## Runtime fix it needed

The runtime took dyld's image 0 as the executable's Mach header in `loader.rs` (the test host), `overflow.rs` and `sites.rs`. An inserted library is image 0, so a linked test program crashed with SIGSEGV. All three now use `_NSGetMachExecuteHeader()`. The snapshot_costs tests failed without it.
