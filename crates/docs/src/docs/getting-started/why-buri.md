# Why Buri

Buri is a statically typed, immutable language that compiles to native binaries and JavaScript.

Function signatures declare all side effects, so you can understand a file without reading its dependencies.

```buri run
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout };

enum Entry {
    Deposit(Int),
    Withdrawal(Int),
    Correction { was: Int, now: Int },
}

impl Entry {
    // Pure: no context parameter, so no allocation or I/O.
    fn delta(self): Int {
        match (self) {
            .Deposit(n) => n,
            .Withdrawal(n) => 0 - n,
            .Correction { was, now } => now - was,
        }
    }
}

// Allocator and Stdout are the full effect budget; filesystem access is impossible.
export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
    };

    let ledger = [Entry.Deposit(120), Entry.Correction { was: 10, now: 30 }];
    let balance = ledger.map(ctx, fn(e) => e.delta()).sum();
    let _ = io.println(ctx, "balance: ${balance}").ignore();
    .Ok(())
}
```

```stdout
balance: 140
```

## Core guarantees

| Property | How Buri enforces it |
|---|---|
| Side effects | Functions only perform I/O or allocate through an explicit `ctx` parameter. |
| Immutability | All bindings are final, with no references or aliasing. |
| Null safety | Values use `Option` instead of `null`. Callers handle missing values explicitly. |
| Error handling | `Result` is must-use. Ignoring one fails compilation. |
| Safe indexing | Indexing returns `Option` instead of panicking on out-of-bounds access. |
| Exhaustiveness | `match` expressions must cover every variant. |
| Local meaning | No macros, reflection, conditional compilation, or operator overloads. |

## Design priorities

When goals conflict, Buri resolves them in priority order:

1. **Safe:** No `null`, exceptions, or mutation. Out-of-range numeric literals fail at compile time.
2. **Fast to run:** Strict evaluation, monomorphized generics, and guaranteed tail calls keep execution predictable. See [`language/evaluation.md`](../language/evaluation.md). The runtime updates unshared immutable values in place.
3. **Fast to compile:** An unambiguous grammar, mandatory function signatures, and nominal traits let modules parse and check independently. See [How Buri compiles fast](../guides/compile-speed.md).
4. **Friendly:** Diagnostics suggest concrete fixes (`buri docs error <code>`). One binary builds, tests, formats, lints, and serves docs.
5. **Native and JS:** `Int` is 64-bit everywhere with a fixed evaluation order. Each platform passes its own host struct to `main`.

## Core design ideas

### Immutability

Every binding is immutable, with no borrowing or lifetimes. Updating a value returns a new value backed by structural sharing or in-place reuse when unshared.

### Explicit effects

Functions declare capabilities as bounds on `ctx` or `self`. `main` builds a context from the platform host. Functions without `ctx` or an effect-carrying `self` are pure (deterministic and effect-free). Buri tracks `Allocator` separately from I/O; see [the effects guide](../guides/effects.md) and [the purity tiers](../reference/standard-library.md#the-purity-tiers).

### Unambiguous grammar

Parsing never consults name resolution or types, so syntax depends only on the current file. This requires parenthesized `if` conditions, non-associative comparisons, and mandatory `else` branches.

## The name

Búri is the first god in Norse myth, from whom the others descend.

## Next steps

Read [Installing](./installing.md) to set up the toolchain, or start [Your first program](./first-program.md). Run `buri docs cli docs` to see how documentation examples are compiled and tested.
