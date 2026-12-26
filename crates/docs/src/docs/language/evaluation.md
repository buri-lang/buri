## 8. Evaluation

### 8.1 Immutability

Every binding is immutable. Buri has no assignment, no `mut`, and no interior mutability. Updating a value builds a new one:

```buri
# struct User {
#     id: Int,
#     name: Str,
# }
#
# fn rename(u: User): User {
    let u2 = User { ..u, name: "new" };
#     u2
# }
```

Implementations may share structure or update unshared values in place, with no observable difference.

### 8.2 Strictness and order

Buri evaluates strictly in a fixed order:

- A block evaluates its `let` bindings top to bottom, then its result.
- A call evaluates its arguments left to right, then applies the function.
- A binary operator evaluates its operands left to right; `&&` and `||` short-circuit.
- `if` evaluates its condition, then one branch.
- `match` evaluates its scrutinee, then tests arms in order, running a guard only when its pattern matches.

Effects are ordinary function calls, so this evaluation order sequences them. Implementations may reorder or drop work only when the result stays indistinguishable.

```buri wrap=body run
let _ = io.println(ctx, "first").ignore();
let _ = io.println(ctx, "second").ignore(); // guaranteed to print second
```

```stdout
first
second
```

### 8.3 Recursion and tail calls

Recursion is the only looping construct. Implementations **must** eliminate tail calls, including mutually recursive calls, so tail-recursive functions run in constant stack.

Non-tail recursion that exhausts the stack aborts.

#### 8.3.1 How, on a target without native tail calls

Native backends lower a tail call directly. On JavaScript, the compiler eliminates tail calls by shape:

| Shape | Transformation | Cost |
|---|---|---|
| Self tail call | Loop with parameter rebinding | None |
| Statically known mutual tail calls | Merged function with a dispatch switch | One branch per bounce |
| Tail call through a function value | Trampoline returning a thunk driven by a loop | One allocation per bounce |

An abort inside a transformed group reports fewer stack frames than the source suggests, while preserving source locations.

### 8.4 Closures

Lambdas capture immutable values by value, subject to the capture rule in Section 10.6.

---
