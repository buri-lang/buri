---
title: A cross build's runtime has no networking
message: a {output} output built on {host} has no networking runtime, so {operations} cannot be compiled
note: the runtime this host builds for {output} leaves out the `net` feature, which carries networking, tasks, timers and actors
fix: build this output on a {output} host
reproduction: none
---
# A cross build's runtime has no networking

A native output for another system links against a runtime this host builds
for it. That runtime leaves out the `net` feature, so a program that listens,
connects, runs tasks in parallel, starts a timer or opens an actor's mailbox
can't be built for that system here.

Your program and your toolchain are fine. The same toolchain builds the program
for this host, and builds it for the other system on a host of that system.

A plain `buri build` skips such an output with a warning. Naming it with
`--output` asks for it, so the build fails with this error instead.
