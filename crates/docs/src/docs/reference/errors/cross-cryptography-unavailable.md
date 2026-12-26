---
title: A cross build's runtime has no cryptography
message: a {output} output built on {host} has no cryptography runtime, so {call} cannot be compiled
note: the runtime this host builds for {output} leaves out the `crypto` feature, which carries secure randomness and `core/crypto`
fix: build this output on a {output} host
reproduction: none
---
# A cross build's runtime has no cryptography

A plain `buri build` skips this output with a warning. Passing `--output` explicitly fails with this error instead.
