#!/bin/sh
# Fails unless the executable $1 loads only libraries every machine of its OS
# has: on macOS those under /usr/lib and /System, on Linux none at all (a static
# executable). A release that loads anything else, such as Homebrew's LLVM,
# fails to start on a machine without it.
set -eu
bin=$1
case $(uname -s) in
  Darwin)
    if otool -L "$bin" | grep -E '^[[:space:]]' | grep -Ev '^[[:space:]]+/(usr/lib|System)/'; then
      echo "$bin loads the libraries above, which are outside the system" >&2
      exit 1
    fi
    ;;
  *)
    if ! file "$bin" | grep -Eq 'static-pie|statically linked'; then
      file "$bin" >&2
      echo "$bin is not a static executable" >&2
      exit 1
    fi
    ;;
esac
echo "$bin loads only system libraries"
