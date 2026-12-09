#!/bin/sh
# Usage: sh .github/linker.sh <llvm-config> <out-dir>
#
# Builds the lld that release archives ship as libexec/buri: lld's static
# libraries from LLVM's release source, at the version <llvm-config> reports,
# linked with cli/linker/resident.cpp and LLVM's static libraries into one
# binary with no dependencies outside the system. It writes
# <out-dir>/ld64.lld (macOS) or <out-dir>/ld.lld (Linux), and beside it
# <name>-resident, a symlink to the same binary that serves links to buri.
#
# No package ships lld's static libraries for LLVM 21 (Homebrew's and
# Alpine's lld are shared), so lld is built here: the lldMachO or lldELF
# library and lldCommon, about 150 files.
set -eu
config=$1
out=$2
version=$("$config" --version)
version=${version%git}
case $(uname -s) in
  Darwin) linker=ld64.lld flavour=MachO ;;
  *) linker=ld.lld flavour=ELF ;;
esac
work=${LINKER_WORK:-$PWD/target/linker}
src=$work/llvm-project-$version.src
mkdir -p "$work" "$out"
if [ ! -d "$src/lld" ]; then
  curl -fsSL --retry 3 \
    "https://github.com/llvm/llvm-project/releases/download/llvmorg-$version/llvm-project-$version.src.tar.xz" \
    | tar -xJ -C "$work" "llvm-project-$version.src/lld" "llvm-project-$version.src/cmake" \
      "llvm-project-$version.src/libunwind/include"
fi
# Homebrew's LLVM config asks CMake for zstd's static library, from Homebrew.
prefix=
if [ "$(uname -s)" = Darwin ] && command -v brew >/dev/null; then
  prefix=$(brew --prefix zstd)
fi
cmake -S "$src/lld" -B "$work/build" -DCMAKE_BUILD_TYPE=Release -DCMAKE_PREFIX_PATH="$prefix" \
  -DLLVM_DIR="$("$config" --cmakedir)" -DBUILD_SHARED_LIBS=OFF -DLLVM_INCLUDE_TESTS=OFF >/dev/null
cmake --build "$work/build" --target "lld$flavour" lldCommon --parallel "$(getconf _NPROCESSORS_ONLN)"

# LLVM's own libraries and the system ones it needs, all static. On macOS only
# zstd lacks a system copy, so it comes from Homebrew's static archive.
system=$("$config" --link-static --system-libs)
case $(uname -s) in
  Darwin)
    zstd=$prefix/lib/libzstd.a
    if [ -f "$zstd" ]; then system=$(echo "$system" | sed "s|-lzstd|$zstd|"); fi
    flags="-Wl,-dead_strip"
    ;;
  *) flags="-static -Wl,--gc-sections" ;;
esac
# shellcheck disable=SC2046,SC2086
${CXX:-c++} -std=c++17 -O2 -Wall -Werror -isystem "$src/lld/include" -isystem "$("$config" --includedir)" \
  cli/linker/resident.cpp "$work/build/lib/liblld$flavour.a" "$work/build/lib/liblldCommon.a" \
  -L"$("$config" --libdir)" $("$config" --link-static --libs) $system $flags -o "$out/$linker"
strip "$out/$linker"
ln -sf "$linker" "$out/$linker-resident"

# The binary must run on hosts without LLVM: on macOS only system libraries,
# on Linux no dynamic libraries at all.
case $(uname -s) in
  Darwin)
    if otool -L "$out/$linker" | tail -n +2 | grep -Ev '^\s+/(usr/lib|System)/'; then
      echo "$out/$linker loads libraries outside the system" >&2
      exit 1
    fi
    ;;
  *)
    if ! file "$out/$linker" | grep -Eq 'static-pie|statically linked'; then
      file "$out/$linker" >&2
      exit 1
    fi
    ;;
esac
"$out/$linker" --version
