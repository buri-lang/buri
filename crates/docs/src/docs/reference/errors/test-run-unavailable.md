---
title: A test runs only where this toolchain can build it
message: this toolchain cannot build a {platform} test binary
reproduction: none
---
# A test runs only where this toolchain can build it

```text
error: this toolchain cannot build a macos test binary [test-run-unavailable]
```

Run the suite on JavaScript with `buri test --output=js`, set `test { backends: [JS] }`, or remove `NATIVE` from `test.backends`.

To enable native test builds instead:

- Debug builds need the `backend-stencil` feature, a host stencil library, the runtime archive from `cargo build -p buri`, and a C compiler (`cc` or `CC`).
- Release builds need `backend-llvm` with LLVM 21 and `LLVM_SYS_211_PREFIX` set.
