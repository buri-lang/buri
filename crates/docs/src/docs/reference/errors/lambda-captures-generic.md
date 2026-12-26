---
title: A lambda may not capture a value that could be a context
message: a lambda may not capture `{name}`, whose type `{type}` could be a context
note: a generic body is checked once, for every instantiation at once (guides/compile-speed.md), so a type parameter here stands for a context type too — and `fn wrap<T>(x: T, f: fn(T) => ()): fn() => ()` would otherwise launder one into a closure whose type mentions no effect at all
fix: take it as a parameter of the lambda instead — the `fn(C, A) => B` shape a `*Ctx` combinator passes — or return the value rather than a closure over it
---
# A lambda may not capture a value that could be a context

```text
error: a lambda may not capture `x`, whose type `T` could be a context [lambda-captures-generic]
```

```buri fail code=lambda-captures-generic
fn hide<T>(x: T): fn() => T {
    fn() => x
}
```

Two kinds of generic values can be captured:

- A type parameter with an ordinary trait bound, such as `T: Equal`.
- A function type, such as `fn(A) => B`.
