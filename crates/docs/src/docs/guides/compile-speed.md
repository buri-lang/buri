# How Buri compiles fast

Buri keeps compilation fast by enforcing language rules that make parsing independent, checking local, and trait resolution a table lookup.

```buri
/// The signature is the contract: `total`'s body cannot affect callers,
/// and callers cannot affect how `total` checks.
fn total(xs: [Int]): Int {
    xs.fold(fn(n, x) => n + x, 0)
}
```

## Language invariants

| Invariant | Compiler consequence |
|---|---|
| **Context-free parsing** | Grammar rules never consult names or types (`if`/`match` subjects use parentheses, with no expression statements or casts). Every file parses in one pass in parallel, and `buri format`, `buri lint`, and the LSP work without a build graph. |
| **Mandatory signatures** | Top-level functions declare all parameter and return types, so inference stays inside each body. Function bodies check in parallel, and editing a body never rechecks callers. |
| **Single-pass resolution and inference** | Name resolution and type inference share one outside-in, left-to-right pass. Method lookup needs only the receiver's head type constructor. Buri omits overloading, and nominal conformance ([`language/types.md` §5.12.1](../language/types.md)) makes bound checks a table lookup. |
| **Explicit module surface** | Conformance is declared, so private changes never alter a module's interface. Dependents recheck only when an exported declaration changes ([`build/hermeticity.md`](../reference/build/hermeticity.md)). |
| **Polymorphic checking** | Generic bodies check once and verify bounds at call sites, keeping checking linear in source size. Monomorphization runs only during codegen for reachable code. |
| **No fixpoint passes** | Buri omits blanket impls, associated types, supertraits ([`language/types.md` §5.12.5](../language/types.md)), subtyping, effect inference, and cross-module exhaustiveness so checking never loops to a fixpoint. |

## Scope of the guarantee

Monomorphization and native optimization still scale with reachable code, and cold builds compile the standard library. The front end stays proportional to program size and runs in parallel across independent files. See [`build/hermeticity.md`](../reference/build/hermeticity.md) for incremental caching.
