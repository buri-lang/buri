---
title: A trait or an effect takes no type parameters of its own
message: '`{name}` declares type parameters of its own'
note: an `impl` names a trait without arguments, so there is nowhere to say what the trait's own parameters are bound to
fix: move the parameters onto the methods that need them, as in `fn read<T>(self, id: Int): T;`
---
# A trait or an effect takes no type parameters of its own

```text
error: `Store` declares type parameters of its own [generic-effect-unsupported]
```

```buri fail code=generic-effect-unsupported
trait Store<T> {
    fn get(self, key: Str): T;
}
```

Move the type parameters onto the individual methods instead:

```buri
trait Store {
    fn get<T>(self, key: Str): T;
    fn put<T>(self, key: Str, value: T): ();
}
```
