# Methods, and traits as interfaces

Declare methods inside an `impl` block in the type's defining module, with `self` as the first parameter.

```buri
# struct Square {
#     height: Int,
#     width: Int,
# }

impl Square {
    export fn area(self): Int {
        self.height * self.width
    }
}
```

Method calls like `x.f(a)` resolve statically on `x`'s type, so importing a type brings its methods into scope automatically:

```buri repo=cli/tests/example
from "//lib/money" import { Cents };

fn settles(owed: Cents, paid: Cents): Bool {
    owed.add(paid).isZero() // resolves without importing `add` or `isZero`
}
```

Traits define nominal interfaces. The prelude declares `Ordered`:

```buri sig
trait Ordered {
    fn compare(self, other: Self): Order;
}
```

Satisfy a trait with `derive` or an `impl Trait for Type` block:

```buri
# struct Version(Int);

# derive Equal, Ordered, Show for Playlist; // generates them structurally
struct Playlist(Int);

impl Ordered for Version {
    fn compare(self, other: Version): Order {
        self.0.compare(other.0)
    }
}
```

Each `(trait, type)` pair has at most one implementation in the type's defining module. See [`language/types.md`](../language/types.md) (§5.12) for trait rules and omitted features.

Operators dispatch to trait methods, so newtypes can derive arithmetic:

```buri
derive Add, Subtract, Ordered, Show for Meters;
struct Meters(F64);

# fn demo(): Meters {
    let total = Meters(1.5) + Meters(2.0); // Meters
    let bad = Meters(1.5) + 2.0; // ERROR: expected `Meters`, found a float literal
#     total
# }
```

Operator implementations cannot take a `ctx` parameter, so operators never allocate or perform effects.
