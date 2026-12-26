---
title: A cross build's runtime has no networking
message: a {output} output built on {host} has no networking runtime, so {call} cannot be compiled
note: the runtime this host builds for {output} leaves out the `net` feature, which carries networking, tasks, timers and actors
fix: build this output on a {output} host
reproduction: none
---
# A cross build's runtime has no networking

A plain `buri build` skips this output with a warning. Passing `--output` requests it explicitly and fails with this error.
