---
title: An expression nests to a bounded depth
message: expression nests too deeply
fix: split it with `let` bindings; the limit exists so a pathological input cannot exhaust the parser's stack
reproduction: none
---

An expression, type or pattern nests at most 256 levels deep. It is the first
level, and each parenthesis, bracket, brace, type-argument list, call, prefix
operator and lambda inside it adds one, so `((1))`, `[[Int]]` and `--1` are
each three deep.

The count carries on from a `match` into its patterns, and from an expression
into the type arguments written in it.
