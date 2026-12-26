---
title: An `impl` method is not separately exported
message: an `impl` method is not separately exported
note: conformance is a property of the type, visible wherever the type is
fix: drop the `export`
---
# An `impl` method is not separately exported

```text
error: an `impl` method is not separately exported [impl-method-export]
```

```buri fail code=impl-method-export
# from "core/order" import { Equal };
export struct Version { export major: Int }

impl Equal for Version {
  export fn equal(self, other: Version): Bool { self.major == other.major }
}
```

Use `export` only on inherent methods in an `impl Type` block.
