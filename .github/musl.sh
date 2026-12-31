#!/bin/sh
# Builds a nightly Linux leg inside alpine:3.23 (or the prebuilt GHCR image
# built from `.github/Dockerfile.nightly-alpine`): `sh .github/musl.sh <target>`,
# from the repository root, which the container mounts. Called as root, it
# ensures the packages are installed, then runs the build as the checkout's
# owner so build outputs and bind-mounted caches belong to the runner's user.
#
# Packages: a musl-host rustup with the pinned toolchain, clang for
# cli/build.rs's stencil generators (gcc degrades them to empty), lld for fast
# linking of static LLVM 21 archives, sccache for incremental crate caching,
# and Alpine's musl-built LLVM 21 with the static archives its
# `--system-libs --link-static` set names — `-lrt -ldl -lm -lz -lzstd -lxml2`
# (rt/dl/m come from musl's libc; z/zstd/xml2 from their `-static` packages) —
# plus libstdc++ (Alpine's LLVM links libstdc++ and build-base carries
# libstdc++.a). llvm21-static gives llvm-sys LLVM's own component archives to
# link statically. The musl target defaults to crt-static + a PIE relocation
# model, so the plain `--target <musl>` build yields a static-PIE executable.
# libffi/ncurses are not in the static system-libs set but are cheap insurance
# across LLVM configs. cmake, curl, xz and file serve `.github/linker.sh`.
set -eu
target=$1
if [ "$(id -u)" = 0 ]; then
  if ! command -v llvm21-config >/dev/null 2>&1 \
    || ! command -v rustup-init >/dev/null 2>&1 \
    || ! command -v su-exec >/dev/null 2>&1; then
    apk add --no-cache \
      rustup build-base musl-dev clang21 lld \
      llvm21-dev llvm21-static \
      libffi-dev zlib-dev zlib-static zstd-dev zstd-static \
      libxml2-dev libxml2-static ncurses-dev ncurses-static \
      cmake curl xz file su-exec
    # sccache is optional in the fallback path if a mirror/arch lacks it.
    apk add --no-cache sccache || true
  fi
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
  owner=$(stat -c %u .)
  if ! id -u builder >/dev/null 2>&1; then
    adduser -D -u "$owner" builder
  fi
  mkdir -p /home/builder
  chown "$owner" /home/builder
  # Reuse the preinstalled toolchain in /opt/rustup when it matches
  # rust-toolchain.toml; fall back to writable /home/builder/.rustup if
  # rust-toolchain.toml moved ahead of the prebuilt image.
  rustup_home=/home/builder/.rustup
  if [ -d /opt/rustup ] && RUSTUP_HOME=/opt/rustup /opt/cargo/bin/rustc --version >/dev/null 2>&1; then
    rustup_home=/opt/rustup
  fi
  exec su-exec "$owner" env \
    PATH="/opt/cargo/bin:$(llvm21-config --bindir):$PATH" \
    HOME=/home/builder \
    RUSTUP_HOME="$rustup_home" \
    CARGO_HOME=/home/builder/.cargo \
    sh "$0" "$@"
fi

export LLVM_SYS_211_PREFIX="$(llvm21-config --prefix)"
export CC="$(command -v clang-21 || echo /usr/lib/llvm21/bin/clang)"
if ! command -v rustup >/dev/null 2>&1; then
  rustup-init -y --profile minimal --default-toolchain none --no-modify-path
fi
if [ -f "$CARGO_HOME/env" ]; then
  . "$CARGO_HOME/env"
fi
export PATH="$CARGO_HOME/bin:$PATH"
# Skip toolchain installation if the prebuilt image already has rust-toolchain.toml's
# channel and components installed; otherwise install it on demand.
if ! rustc --version >/dev/null 2>&1; then
  rustup toolchain install
fi

# Wire sccache when available so unchanged crates and dependencies hit cache
# across nightly runs.
if command -v sccache >/dev/null 2>&1; then
  export SCCACHE_DIR="$HOME/.cache/sccache"
  export SCCACHE_IDLE_TIMEOUT=0
  export RUSTC_WRAPPER="$(command -v sccache)"
  mkdir -p "$SCCACHE_DIR"
  sccache --start-server || true
  trap 'sccache --stop-server || true' EXIT
fi

# The lld the archive ships, built first so training links through it and its
# resident linker. The workflow caches it.
out="target/$target/release/libexec"
test -x "$out/ld.lld" || CXX="$(command -v clang++-21 || echo /usr/lib/llvm21/bin/clang++)" \
  sh .github/linker.sh "$(command -v llvm21-config)" "$out"
PATH="$PWD/$out:$PATH" sh .github/pgo.sh "$target"
