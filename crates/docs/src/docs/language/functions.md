## 9. Functions

```buri sig
# from "platform/effect" import { Clock };
#
export fn slugify(s: Str): Str;

fn quadratic(a: F64, b: F64, c: F64): Option<(F64, F64)>;

fn retry<T, C: Clock>(
    ctx: C,
    attempts: Int,
    action: fn(C) => Result<T, Str>,
): Result<T, Str>;
```

- Every top-level `fn` declares its parameter types and return type. The compiler infers local bindings and lambdas.
- Parameter and argument lists allow trailing commas.
- Functions are first-class values.
- Buri has no function overloading and no default arguments.

Type inference is local Hindley-Milner without row polymorphism, because mandatory top-level signatures keep inference inside each function body.

---
