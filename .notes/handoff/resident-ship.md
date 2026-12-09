# resident-ship handoff (2026-12-08)

Release archives ship lld: `bin/buri` plus `libexec/buri/` with a static `ld64.lld` (macOS) or `ld.lld` (Linux) and its
`<name>-resident` symlink. buri looks in `<realpath(exe)>/../libexec/buri/` before `PATH` and passes `-B <dir>`.

- `.github/linker.sh <llvm-config> <out>` builds lldMachO/lldELF and lldCommon from LLVM's release source and links them
  with `cli/linker/resident.cpp` and LLVM's static libraries. The nightly caches its output on the hashes of those two
  files.
- Checked locally: Homebrew's `llvm@21` bottle on macOS (86 MB `ld64.lld`, system libraries only) and Alpine edge's
  `llvm21` in Docker (139 MB static `ld.lld`). Neither was run in CI; the first scheduled nightly is the test.
- Alpine's LLVM CMake config names four test archives no package ships. The nightly makes empty ones before linker.sh.
- Homebrew's LLVM config asks CMake for zstd's static library, so linker.sh passes `CMAKE_PREFIX_PATH=$(brew --prefix
  zstd)`.
- `.github/system-libraries.sh` (from release-libllvm) guards buri and the shipped lld in release-tarball.
- Measured in design/PERFORMANCE.md §6.203: instructions a link -25% to -35%, dev codegen a line -6% to -10%, peak RSS
  unchanged (medians within 0.3%).
- Not done: lld's size. `linker.sh` links every LLVM component `llvm-config --libs` names; naming only what lld needs
  might shrink it.
- The flake's Linux resident links zlib and zstd; without them the goals VM's dev shell failed to build.
- An lld found on `PATH` is passed to the driver as `-B <dir>` too. Ubuntu's clang otherwise runs the `ld.lld` beside
  itself, so the resident beside the `PATH` one was never used. ci.yml's test-tools step now runs after the step that
  puts `/usr/lib/llvm-*/bin` on `PATH`, so its `ld.lld` and resident come first.
