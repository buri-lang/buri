#!/bin/sh
# Builds target/<target>/release/buri with profile-guided optimization: an
# instrumented compiler (built with `--profile pgo-instrument`, without fat
# LTO) runs a direct corpus training workload, and the final `--release` build
# (fat LTO, single codegen unit) reads the merged profile.
#
# Run from the repository root: `sh .github/pgo.sh <target> [step]`.
#
#   all         (the default) instruments, trains directly on the checked-in
#               corpora and benchmark repos, then builds the release binary.
#   instrument  stops at target/pgo/buri-instrumented.
#   train       runs the training workload on target/pgo/buri-instrumented and
#               stops at target/pgo/buri.profdata.
#   use P...    merges the profiles P into target/pgo/buri.profdata and builds
#               with it.
set -eu
target=$1
step=${2:-all}
work=$PWD/target/pgo
case $step in
  all|instrument) rm -rf "$work" ;;
  train)
    test -s "$work/buri-instrumented" || { echo "no instrumented build at $work/buri-instrumented" >&2; exit 1; }
    ;;
  use)
    shift 2
    [ $# -gt 0 ] || { echo "use wants the profiles to merge" >&2; exit 2; }
    for p in "$@"; do test -s "$p" || { echo "no profile at $p" >&2; exit 1; }; done
    ;;
  *) echo "unknown step $step: want all, instrument, train or use" >&2; exit 2 ;;
esac
host=$(rustc -vV | sed -n 's/^host: //p')
profdata="$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-profdata"
# A plain release build drops LLVM's interpreter and JIT, but the instrumented
# build keeps them, and on a musl target they need two things it lacks:
# `__clear_cache`, which only libgcc defines, and libffi, which inkwell asks
# for as a shared library. A shared libffi makes the binary dynamic, with a
# loader musl doesn't have, so `$work/static` offers only the archive and is
# searched first. Neither resolves anything else.
#
# On Linux, link with lld when `cc` accepts `-fuse-ld=lld` so linking static
# LLVM 21 archives doesn't stall in GNU ld.
link=
mkdir -p "$work"
case $target in *-linux-musl)
  mkdir -p "$work/static"
  ln -sf "$(cc -print-file-name=libffi.a)" "$work/static/libffi.a"
  link="-Clink-arg=-lgcc -Lnative=$work/static"
  if printf 'int main(void){return 0;}\n' | "${CC:-cc}" -fuse-ld=lld -x c - -o "$work/lld-probe" 2>/dev/null; then
    rm -f "$work/lld-probe"
    link="$link -Clink-arg=-fuse-ld=lld"
  fi
  ;;
*-apple-darwin)
  # LLVM is linked statically, and Homebrew's LLVM names `-lzstd`. Homebrew's
  # lib directory holds zstd's dylib beside its archive, and the linker would
  # take the dylib, so `$work/static` offers only the archive and is searched
  # first.
  mkdir -p "$work/static"
  ln -sf "$(brew --prefix zstd)/lib/libzstd.a" "$work/static/libzstd.a"
  link="-Lnative=$work/static" ;;
esac
# cc-rs hands `-Cprofile-generate` and `-Cprofile-use` on to the C it compiles,
# and a clang of another LLVM writes and reads profiles rustc's tools don't, so
# the C stays out of the profile. cc-rs reads `CFLAGS_<target>` last, and
# llvm-sys overwrites plain `CFLAGS`, so that is where both are turned off.
cflags=CFLAGS_$(echo "$target" | tr - _)

if [ "$step" = all ] || [ "$step" = instrument ]; then
  # Built with `--profile pgo-instrument` (opt-level 2, no fat LTO, 16 CGUs):
  # LLVM IR-level PGO hashes and instruments functions pre-LTO, so this
  # throwaway binary produces the same IR profile ~3-4x faster.
  # Enough value counters keep the profiler from warning on stderr.
  env "$cflags=-fno-profile-generate" \
  RUSTFLAGS="-Cprofile-generate=$work/raw -Cllvm-args=-vp-counters-per-site=8 $link" \
    cargo build --profile pgo-instrument --features backend-llvm -p buri \
    --target "$target"
  mv "target/$target/pgo-instrument/buri" "$work/buri-instrumented"
  # Drop only the pgo-instrument profile outputs so macOS's 14 GB disk stays
  # roomy while Cargo's shared deps/build-script caches remain intact.
  rm -rf "target/$target/pgo-instrument"
fi

if [ "$step" = all ] || [ "$step" = train ]; then
  rm -rf "$work/train" "$work/raw"
  mkdir -p "$work/train/home" "$work/raw"
  buri="$work/buri-instrumented"
  chmod +x "$buri"

  # Every run of buri merges its counts into one pooled file.
  export LLVM_PROFILE_FILE="$work/raw/default_%m.profraw"
  train_home="$work/train/home"
  steps=0

  run_step() {
    label=$1
    dir=$2
    shift 2
    if ! (cd "$dir" && HOME="$train_home" "$buri" "$@" >/dev/null); then
      echo "PGO training step failed ($label): buri $*" >&2
      exit 1
    fi
    steps=$((steps + 1))
  }

  # 1. All checked-in compiler corpora: JS (debug + release minifier),
  #    native (debug stencil + release LLVM), `gen`, and `format --check`.
  for dir in cli/benches/corpora/*/; do
    name=$(basename "$dir")
    ws="$work/train/corpora/$name"
    mkdir -p "$ws/bench"
    : > "$ws/REPO.buri"
    cp "$dir"/src/*.buri "$ws/bench/"
    printf 'binary {\n    outputs: [{ platform: "node" }]\n}\n' > "$ws/bench/BUILD.buri"
    run_step "corpora/$name gen (node)" "$ws" gen
    run_step "corpora/$name build (node)" "$ws" build --force
    run_step "corpora/$name build --release (node)" "$ws" build --release --force
    run_step "corpora/$name format" "$ws" format --check

    sed 's|from "node" import { NodeHost };|from "native" import { NativeHost };|; s|NodeHost|NativeHost|g' \
      "$ws/bench/main.buri" > "$ws/bench/main.buri.tmp"
    mv "$ws/bench/main.buri.tmp" "$ws/bench/main.buri"
    printf 'binary {\n    outputs: [{ platform: "native" }]\n}\n' > "$ws/bench/BUILD.buri"
    run_step "corpora/$name gen (native)" "$ws" gen
    run_step "corpora/$name build (stencil)" "$ws" build --force
    run_step "corpora/$name build --release (llvm)" "$ws" build --release --force
  done

  # 2. Real-world native algorithm suite (~35 programs): stencil, LLVM,
  #    formatter, linter, and build graph query.
  cp -R cli/benches/runtime "$work/train/runtime"
  rm -rf "$work/train/runtime/.buri"
  run_step "runtime build (stencil)" "$work/train/runtime" build --force
  run_step "runtime build --release (llvm)" "$work/train/runtime" build --release --force
  run_step "runtime format" "$work/train/runtime" format --check
  # `cli/benches/runtime` carries intentional benchmark-style lint warnings, so
  # `buri lint` may exit 1 (findings) as well as 0; anything else is a failure.
  rc=0
  (cd "$work/train/runtime" && HOME="$train_home" "$buri" lint >/dev/null 2>&1) || rc=$?
  if [ "$rc" -ne 0 ] && [ "$rc" -ne 1 ]; then
    echo "PGO training step failed (runtime lint): exit $rc" >&2
    exit 1
  fi
  steps=$((steps + 1))
  run_step "runtime query" "$work/train/runtime" query 'sources(//nbody)'

  # 3. Multi-package workspace (`kvstore`): stencil, LLVM, format, lint, query.
  cp -R cli/benches/kvstore "$work/train/kvstore"
  rm -rf "$work/train/kvstore/.buri"
  run_step "kvstore build (stencil)" "$work/train/kvstore" build --force
  run_step "kvstore build --release (llvm)" "$work/train/kvstore" build --release --force
  run_step "kvstore format" "$work/train/kvstore" format --check
  run_step "kvstore lint" "$work/train/kvstore" lint
  run_step "kvstore query" "$work/train/kvstore" query 'deps(//apps/soak)'

  # 4. Instruction-count programs and kernels: stencil + LLVM.
  for sub in programs kernels; do
    cp -R "cli/benches/instructions/$sub" "$work/train/$sub"
    rm -rf "$work/train/$sub/.buri"
    run_step "instructions/$sub build (stencil)" "$work/train/$sub" build --force
    run_step "instructions/$sub build --release (llvm)" "$work/train/$sub" build --release --force
  done

  # 5. Standard library and language conformance repo: typechecking and format
  #    across ~40 libraries.
  cp -R cli/tests/conformance "$work/train/conformance"
  rm -rf "$work/train/conformance/.buri"
  run_step "conformance build" "$work/train/conformance" build --force
  run_step "conformance format" "$work/train/conformance" format --check

  # 6. Error recovery and diagnostic rendering (human + JSON).
  err_ws="$work/train/recovery"
  mkdir -p "$err_ws/app"
  : > "$err_ws/REPO.buri"
  printf 'binary {\n    outputs: [{ platform: "native" }]\n}\n' > "$err_ws/app/BUILD.buri"
  cat > "$err_ws/app/main.buri" <<'EOF'
from "native" import { NativeHost };

fn broken(x: Int): Str {
    let y = x + "mismatch";
    let z = missing_ident(1, 2
    y
}

export fn main(host: NativeHost): Result<(), Str> {
    let n: Int = broken(42);
    .Ok(())
}
EOF
  if (cd "$err_ws" && HOME="$train_home" "$buri" build --force >/dev/null 2>&1); then
    echo "PGO training step failed (recovery): expected non-zero exit" >&2
    exit 1
  fi
  if (cd "$err_ws" && HOME="$train_home" "$buri" build --force --error-format=json >/dev/null 2>&1); then
    echo "PGO training step failed (recovery json): expected non-zero exit" >&2
    exit 1
  fi
  steps=$((steps + 2))

  # 7. Built-in docs rendering and search.
  run_step "docs" "$work/train" docs
  run_step "docs search" "$work/train" docs search native

  echo "training: $steps steps passed"
  "$profdata" merge -o "$work/buri.profdata" "$work/raw"
  test -s "$work/buri.profdata" || { echo "merged profile is empty" >&2; exit 1; }
  rm -rf "$work/train" "$work/raw"
fi

if [ "$step" = use ]; then
  mkdir -p "$work"
  "$profdata" merge -o "$work/buri.profdata" "$@"
fi

if [ "$step" = all ] || [ "$step" = use ]; then
  test -s "$work/buri.profdata" || { echo "no profile at $work/buri.profdata" >&2; exit 1; }
  env "$cflags=-fno-profile-use" RUSTFLAGS="-Cprofile-use=$work/buri.profdata $link" \
    cargo build --release --features backend-llvm -p buri --target "$target"
fi
