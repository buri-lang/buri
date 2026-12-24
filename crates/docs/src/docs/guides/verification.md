# Contracts and static verification

Write `requires`, `ensures`, `invariant`, `recurses`, and `terminates` directly on functions and structs. The body is the proof — no separate proof block or external solver.

```buri
export fn clamp(x: Int, lo: Int, hi: Int): Int
    requires (lo <= hi)
    ensures (lo <= return && return <= hi)
{
    if (x < lo) { lo } else if (x > hi) { hi } else { x }
}
```

- `requires` states what every caller must prove before calling the function.
- `ensures` states what the function proves about `return` (its result) for callers to use.
- Contract expressions must be pure (no `ctx`, no IO). Effectful functions can still carry `requires` and `ensures` over their pure parameters and return value.

## Struct invariants

Place `invariant (...)` inside the struct body beside its fields, referencing fields through `self`.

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

Validate external data once at the boundary (like `parsePageSize`). Inside the guarded branch, constructing `PageSize { value: raw }` proves the invariant statically, and every downstream function taking a `PageSize` assumes `1 <= pageSize.value <= 100` automatically.

## Bounds-checked indexing (`list.at`)

`xs.at(i)` requires `0 <= i && i < xs.length()` and returns `T` directly instead of `Option<T>`.

```buri
export fn firstOr(xs: [Int], fallback: Int): Int {
    if (xs.length() > 0) { xs.at(0) } else { fallback }
}
```

In debug builds, `xs.at(i)` checks bounds and aborts on out-of-bounds. In `buri build --release`, the verifier proves the bounds statically and elides the check.

## Termination (`recurses` and `terminates`)

Pair `recurses` with `terminates` to prove a recursive function halts. Both clauses always appear together.

```buri
export fn binarySearchGo(xs: [Int], target: Int, lo: Int, hi: Int): Option<Int>
    requires (0 <= lo && lo <= hi && hi <= xs.length())
    recurses (hi - lo decreases)
    terminates (lo == hi)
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

Use `recurses (expr decreases)` when a value shrinks toward the base case, or `recurses (expr increases)` when an index walks up toward a bound.

## Quantifiers (`forall`)

Use `forall` inside contracts to state element-level properties over lists or integers.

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

- Debug builds (`buri build`, `buri test`) skip static verification to stay fast and emit runtime traps for `requires`, struct `invariant`, and `list.at` (postconditions in `ensures` are checked statically by `buri verify` and `buri build --release`, not at runtime in debug builds). `buri test --release` compiles tests in release mode without running the static verification gate — run `buri verify //...` to verify test files.
- Functions with `requires` cannot be passed directly as function values under `buri verify` / `--release` (wrap them in a lambda that checks or proves the precondition), and trait `impl` methods cannot add extra `requires` clauses.
- Functions with no contracts, no calls to `requires`-constrained functions, and no invariant structs skip verification completely.
- For multi-step protocols and state machines, use `core/testing/statemachine` to exhaustively explore reachable states in tests.
