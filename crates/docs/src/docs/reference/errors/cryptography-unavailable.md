---
title: Secure randomness needs a cryptography-enabled toolchain
message: this toolchain was built without cryptography, so {operations} cannot be compiled
note: the native runtime reaches the operating system's generator through a `getrandom` dependency behind a `crypto` feature that is on by default, and this toolchain's copy of it was built without them
fix: install a toolchain built with the runtime's `crypto` feature, or build one with `cargo build -p buri` and `BURI_RUNTIME_CRYPTO` unset
reproduction: none
---
# Secure randomness needs a cryptography-enabled toolchain

```text
error: this toolchain was built without cryptography, so `host.HostEntropy.bytes` cannot be compiled [cryptography-unavailable]
```

The `crypto` feature also enables `core/crypto` (`seal`, `open`, `verifyEs256`, `verifyRs256`, `verifyEd25519`). If you only need non-cryptographic randomness, use `core/random`.
