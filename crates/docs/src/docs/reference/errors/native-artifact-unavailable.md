---
title: A native artifact needs a toolchain that builds one
message: no native artifact for {output}
note: {reason}
fix: {fix}
reproduction: none
---
# A native artifact needs a toolchain that builds one

The diagnostic note names which piece is missing:

- A macOS native artifact requires a macOS host. Build on macOS or declare a `node` output instead.
- A toolchain without `libburi_rt.a` can only build JavaScript outputs.
- `--release` requires the `backend-llvm` feature with LLVM 21 and `LLVM_SYS_211_PREFIX`. Omit `--release` to use the default backend.
