#!/bin/sh
# Builds a nightly Linux leg inside alpine:edge: `sh .github/musl.sh <target>`,
# from the repository root, which the container mounts. Called as root, it
# installs the packages and test tools, then runs the build as the checkout's
# owner.
#
# Packages: a musl-host rustup with the pinned toolchain, clang for
# cli/build.rs's stencil generators (gcc degrades them to empty), and Alpine's
# musl-built LLVM 21 with the static archives its `--system-libs --link-static`
# set names — `-lrt -ldl -lm -lz -lzstd -lxml2` (rt/dl/m come from musl's libc;
# z/zstd/xml2 from their `-static` packages) — plus libstdc++ (Alpine's LLVM
# links libstdc++ and build-base carries libstdc++.a). llvm21-static gives
# llvm-sys LLVM's own component archives to link statically. The musl target
# defaults to crt-static + a PIE relocation model, so the plain
# `--target <musl>` build yields a static-PIE executable. libffi/ncurses are not
# in the static system-libs set but are cheap insurance across LLVM configs.
# findutils gives `.github/pgo.sh` an `xargs -P`. cmake, curl, xz and file serve
# `.github/linker.sh`.
#
# The PGO training runs the e2e suites, and a test that fails trains less of
# the compiler. So the training gets what ci.yml's test job has: node and bun
# at the pinned versions, mold, LLVM's binary tools, the x86_64 and aarch64 musl
# standard libraries for the cross tests, procps's `ps` and util-linux's
# `script` (busybox has neither as the suites use them), and lld with its
# resident linker. And it runs as the checkout's owner, not root, whom no
# permission refuses, so the tests of unwritable files hold. The build outputs
# then belong to the runner's user too.
set -eu
target=$1
if [ "$(id -u)" = 0 ]; then
  apk add --no-cache \
    rustup build-base musl-dev clang21 lld \
    llvm21-dev llvm21-static \
    libffi-dev zlib-dev zlib-static zstd-dev zstd-static \
    libxml2-dev libxml2-static ncurses-dev ncurses-static findutils \
    cmake curl xz file \
    mold procps-ng util-linux-misc su-exec unzip
  ver="$(llvm21-config --version)"
  case "$ver" in
    21.*) ;;
    *) echo "Alpine llvm21 is $ver, not 21.x" >&2; exit 1 ;;
  esac
  # Alpine's LLVM CMake config names archives no package ships
  # (libLLVMTestingAnnotations.a), and CMake refuses a config with a missing
  # file, so empty archives stand in for them; lld links none of them.
  prefix="$(llvm21-config --prefix)"
  for a in $(grep -ho "/lib/lib[A-Za-z0-9_]*\.a" "$(llvm21-config --cmakedir)"/LLVMExports-*.cmake); do
    test -e "$prefix$a" || ar rc "$prefix$a"
  done
  case $(uname -m) in
    x86_64) node_arch=x64 bun_arch=x64 ;;
    aarch64) node_arch=arm64 bun_arch=aarch64 ;;
    *) echo "no test tools for $(uname -m)" >&2; exit 1 ;;
  esac
  tools=/opt/test-tools
  mkdir -p "$tools"
  node=$(cat .node-version)
  curl -fsSL --retry 3 \
    "https://unofficial-builds.nodejs.org/download/release/v$node/node-v$node-linux-$node_arch-musl.tar.xz" \
    | tar -xJ -C "$tools"
  bun=$(cat .bun-version)
  curl -fsSL --retry 3 -o "$tools/bun.zip" \
    "https://github.com/oven-sh/bun/releases/download/bun-v$bun/bun-linux-$bun_arch-musl.zip"
  unzip -q "$tools/bun.zip" -d "$tools"
  owner=$(stat -c %u .)
  adduser -D -u "$owner" builder
  exec su-exec builder env \
    PATH="$tools/node-v$node-linux-$node_arch-musl/bin:$tools/bun-linux-$bun_arch-musl:$(llvm21-config --bindir):$PATH" \
    HOME=/home/builder sh "$0" "$@"
fi

export LLVM_SYS_211_PREFIX="$(llvm21-config --prefix)"
export CC="$(command -v clang-21 || echo /usr/lib/llvm21/bin/clang)"
rustup-init -y --profile minimal --default-toolchain none --no-modify-path
. "$HOME/.cargo/env"
rustup toolchain install
rustup target add x86_64-unknown-linux-musl
rustup target add aarch64-unknown-linux-musl
# The lld the archive ships, built first so the training links through it and
# its resident linker, as ci.yml's test job does. The workflow caches it.
out="target/$target/release/libexec"
test -x "$out/ld.lld" || CXX="$(command -v clang++-21 || echo /usr/lib/llvm21/bin/clang++)" \
  sh .github/linker.sh "$(command -v llvm21-config)" "$out"
PATH="$PWD/$out:$PATH" sh .github/pgo.sh "$target"
