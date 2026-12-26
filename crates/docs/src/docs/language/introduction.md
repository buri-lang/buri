## 1. Introduction

Buri is a strict, purely functional, statically typed language. Every binding is immutable, and effects pass explicitly as typed arguments. Parsing is context-free and unambiguous without consulting name resolution or types. Data and methods live in separate declarations, with nominal traits, no inheritance, and no loops.

### 1.1 A taste

```buri run
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
# from "platform/effect" import { Allocator, Stdout };

struct Point {
    x: Float,
    y: Float,
}

enum Shape {
    Circle(Float),
    Rect { width: Float, height: Float },
    Empty,
}

// No context parameter, so this can't allocate, read, write, or observe
// anything.
impl Shape {
    fn area(self): Float {
        match (self) {
            .Circle(r) => 3.14159 * r * r,
            .Rect { width, height } => width * height,
            .Empty => 0.0,
        }
    }
}

// `main` builds the program's only context: its whole effect budget. No
// filesystem here, so nothing this program calls can read or write a file.
export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
    };

    let shapes = [Shape.Circle(1.0), Shape.Rect { width: 2.0, height: 3.0 }];
    let total = shapes.map(ctx, fn(s) => s.area()).sumFloat();
    let _ = io.println(ctx, "total area: ${total}").ignore();
    .Ok(())
}
```

```stdout
total area: 9.14159
```

---
