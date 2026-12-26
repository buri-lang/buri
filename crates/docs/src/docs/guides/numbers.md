# Numbers: two names, one set of types

`Int` and `Float` alias `I64` and `F64`, so general-purpose code and fixed-width code interoperate without conversions.

```buri wrap=body
let a = 5; // defaults to Int
let b: U8 = 200; // typed directly as U8
let c: [F32] = [1.5]; // inferred from context
let bad: U8 = 300; // ERROR: 300 is not representable in `U8`
```

Numeric literals take their type from context and default to `Int` or `Float`. The compiler rejects out-of-range literals and mixed-type arithmetic (`1 + 1.0`). Convert between numeric types with methods:

```buri wrap=body
# let small: I32 = 5;
# let big: I64 = 5000;
let exact = small.toI64(); // always exact, returns I64
let maybe = big.toI32(); // may not fit, returns Result<I32, RangeError>
let wrapped = big.wrapToU8(); // keeps low bits for wire formats
```

Each method's return type shows whether the conversion can fail. Overflowing arithmetic aborts; call `x.wrappingAdd(y)`, `x.saturatingAdd(y)`, or `x.checkedAdd(y)` for explicit overflow behavior.
