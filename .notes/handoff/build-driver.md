# Build driver: rustc probes and shared lowering

Both landed in one PR (`land/build-driver`).

- `runtime_cross::tool_version` asks each program each question once per process, keyed by the program as named
  (`RUSTC`, `CARGO`) and its arguments. A cross build of three programs asks `rustc` three questions instead of eight.
  e2e: `cross_programs_ask_rustc_each_question_once` (macOS).
- `lower_unbuilt` claims units in `UnitMemo` (`Claims`). A program waits for units another program claimed for the
  same output, then restores them. e2e: `programs_built_side_by_side_lower_what_they_share_once` decides the race
  with the `units-claimed` and `units-waiting` hold points.

Cold `full`, release buri, best of 5, load 8–10:

| Threads | CPU before → after | Instructions before → after | Bodies lowered before → after | Wall before → after |
| ---: | --- | --- | --- | --- |
| 1 | 2.57 → 2.59 s | 25.00B → 24.97B | 20,432 → 20,432 | 2.60 → 2.62 s |
| 4 | 4.95 → 4.30 s | 29.07B → 26.40B | 49,385 → 20,432 | 1.19 → 1.18 s |
| 12 | 7.37 → 5.51 s | 35.41B → 27.02B | 105,631 → 20,432 | 1.27 → 1.09 s |

Peak RSS at 12 threads went from 2.31–2.47 GB to 1.70–1.81 GB.

Open:

- 12 threads still costs 2.0B (8%) more instructions than 1. The function-level memo (`Made::seen`) keeps a function
  on its second sighting, so programs that wake together still lower a partly shared unit more than once.
- The 1-thread prefix (parse and check) still caps the speedup near 2.3x.
