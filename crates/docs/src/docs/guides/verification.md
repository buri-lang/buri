# Contracts and static verification

Attach `requires`, `ensures`, `invariant`, `recurses`, and `terminates` to functions and structs so the compiler proves them directly from the body.

```buri
export fn clamp(x: Int, lo: Int, hi: Int): Int
    requires (lo <= hi)
    ensures (lo <= return && return <= hi)
{
    if (x < lo) { lo } else if (x > hi) { hi } else { x }
}
```

- `requires` states caller preconditions; `ensures` states postconditions on `return`.
- Contract expressions must be pure (no `ctx` or I/O), though effectful functions can constrain pure parameters and results.

## Struct invariants

Add `invariant (...)` inside a struct using `self`:

```buri
export struct PageSize {
    export value: Int,
    invariant (1 <= self.value && self.value <= 100),
}

export struct Span {
    export start: Int,
    export end: Int,
    invariant (self.start >= 0),
    invariant (self.start <= self.end),
}

export fn parsePageSize(raw: Int): Option<PageSize> {
    if (1 <= raw && raw <= 100) { .Some(PageSize { value: raw }) } else { .None }
}
```

Constructing `PageSize` inside a guarded branch proves its invariant once. Downstream functions taking `PageSize` assume it automatically.

Add `transition (...)` using `old(...)` to enforce monotonic state changes across every update:

```buri
export struct Cursor {
    export committed: Int,
    export applied: Int,
    invariant (0 <= self.applied && self.applied <= self.committed),
    transition (self.committed >= old(self.committed)),
    transition (self.applied >= old(self.applied)),
}

export fn applyThrough(cursor: Cursor, index: Int): Cursor {
    if (cursor.applied <= index && index <= cursor.committed) {
        Cursor { committed: cursor.committed, applied: index }
    } else {
        cursor
    }
}
```

## Bounds-checked indexing (`list.at`)

`xs.at(i)` requires `0 <= i && i < xs.length()` and returns `T`:

```buri
export fn firstOr(xs: [Int], fallback: Int): Int {
    if (xs.length() > 0) { xs.at(0) } else { fallback }
}
```

Debug builds check bounds at runtime. `buri build --release` proves them statically and elides the check.

## Termination (`decreases`)

Attach `decreases (expr)` to prove a recursive function halts—each recursive call must keep the measure non-negative (`>= 0`) and strictly smaller than on entry:

```buri
export fn binarySearchGo(xs: [Int], target: Int, lo: Int, hi: Int): Option<Int>
    requires validSlice (0 <= lo && lo <= hi && hi <= xs.length())
    decreases (hi - lo)
{
    if (lo == hi) {
        .None
    } else {
        let mid = lo + (hi - lo) / 2;
        let v = xs.at(mid);
        if (v == target) {
            .Some(mid)
        } else if (v < target) {
            binarySearchGo(xs, target, mid + 1, hi)
        } else {
            binarySearchGo(xs, target, lo, mid)
        }
    }
}
```

Any `requires`, `ensures`, or `decreases` clause accepts an optional identifier name before `(` (like `validSlice` above) for stable obligation IDs in `buri verify --json`.

## Quantifiers (`forall`)

Use `forall` in contracts to state properties over elements or integers:

```buri
export fn firstNonNegative(xs: [Int]): Int
    requires (xs.length() > 0)
    requires (forall (i: Int) (0 <= i && i < xs.length() => xs.at(i) >= 0))
    ensures (return >= 0)
{
    xs.at(0)
}
```

## Running verification

```
buri verify //...           verify contracts, invariants, and termination
buri build --release //...  verify as a hard gate and elide proven checks
```

- Debug builds (`buri build`, `buri test`) skip static verification and trap at runtime on `requires`, `invariant`, and `list.at` (`ensures` checks statically only).
- `buri test --release` skips verification; run `buri verify //...` to verify tests.
- Under `buri verify` or `--release`, wrap `requires`-constrained functions in a lambda before passing them as values. Trait `impl` methods cannot add `requires`.
- Functions without contracts, invariant structs, or calls to constrained functions skip verification.
- Use `core/testing/statemachine` for multi-step protocol and state-machine tests (`explore`, `exploreActions`, `exploreExhaustive` to fail on `maxStates`/`maxDepth`, and `assertTraceConforms`/`checkTrace` to check recorded traces against an abstract model — trace conformance checks only the observed run).
- Use `core/testing/relation` for bounded relational configurations and seeding state-machine exploration across all valid initial states.
