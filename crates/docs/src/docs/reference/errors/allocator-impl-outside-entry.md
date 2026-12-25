---
title: An `Allocator` in library code must wrap another `Allocator`
message: `{type}` cannot implement `Allocator` without wrapping an existing `Allocator`
note: custom `Allocator` types without a backing allocator are allowed only in `main`, tests, or test-only modules
fix: accept `<C: Allocator>(ctx: C)` from your caller, or store a `C: Allocator` field in `{type}`
---
# An `Allocator` in library code must wrap another `Allocator`

```text
error: `FakeAlloc` cannot implement `Allocator` without wrapping an existing `Allocator` [allocator-impl-outside-entry]
```

## What to do

Accept `<C: Allocator>(ctx: C)` from your caller, or wrap an existing `C: Allocator` in a struct field:

```buri
from "platform/effect" import { Allocator, Region };

export struct Wrapper<C>(C);

impl<C: Allocator> Allocator for Wrapper<C> {
    fn allocate(self, bytes: Int): Region {
        self.0.allocate(bytes)
    }
}
```

## Why

Runtime allocations (`list.map`, `str.format`) use the real heap whenever a function holds any `C: Allocator`. Allowing library code to define an unbacked `impl Allocator` would let pure functions allocate without authority.

## A program that provokes it

```buri fail code=allocator-impl-outside-entry
from "platform/effect" import { Allocator, Region };

struct FakeAlloc {}

impl Allocator for FakeAlloc {
    fn allocate(self, bytes: Int): Region {
        Region(bytes)
    }
}
```
