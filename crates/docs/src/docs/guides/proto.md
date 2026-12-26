# Import a `.proto` schema

A `.proto` file compiles directly to a Buri module with no generated files in your source tree.

## Put the schema in the package

Buri requires Protobuf edition 2026 and rejects proto2, proto3, and older editions.

```proto
// libs/wire/point.proto
edition = "2026";

package demo.v1;

message Point {
    int32 x = 1;
    int32 y = 2;
}
```

## Declare it

Declare the schema in `BUILD.buri` (unlisted schemas fail with `unused-source`):

```textproto schema=build
# libs/wire/BUILD.buri
library {
    generators: [{ tool: "proto", inputs: ["point.proto"] }]
    visibility: ["//visibility:public"]
}
```

## Decide what leaves the library

Re-export symbols from `lib.buri` using the schema path:

```text
// libs/wire/lib.buri
from "//libs/wire/point.proto" export {
    decodePoint, decodePointJson, defaultPoint, encodePoint, encodePointJson, Point,
};
```

## Use the types

Each message generates `default<Name>`, binary codecs (`encode`/`decode`), and JSON codecs (`encode...Json`/`decode...Json`). Codecs allocate and take `ctx`:

```buri repo=cli/tests/conformance package=//lib/proto
from "core/proto" import { ProtoError };
from "platform/effect" import { Allocator };
from "//lib/proto/address.proto" import { Address, decodeAddress, encodeAddress };

export fn roundTrip<C: Allocator>(ctx: C, a: Address): Result<Address, ProtoError> {
    decodeAddress(ctx, encodeAddress(ctx, a))
}
```

Singular fields map to `Option` for presence tracking. Start from `default...()` and set needed fields:

```buri repo=cli/tests/conformance package=//lib/proto
from "//lib/proto/demo.proto" import { defaultEverything, Everything, Shade };

export fn dark(): Everything {
    Everything { ..defaultEverything(), name: .Some("Ada"), shade: .Some(Shade.DARK) }
}
```

Decoding and JSON encoding return `Result<..., ProtoError>` with byte offset, field number, or path.

## Check and format it

`buri build`, `buri test`, `buri lint`, and the LSP validate schemas before codegen:

```text
error: `radius` and `sides` both use field number 3 [proto-duplicate-field]
  --> libs/wire/shape.proto:17:5
   |
17 |     double radius = 3;
   |     ^^^^^^^^^^^^^^^^^^
```

`buri format` formats `.proto` files (`--check` fails on diffs):

```proto
// libs/wire/point.proto
edition = "2026";

package demo.v1;

message Point {
    int32 x = 1; // east
    int32 y = 2;
}
```

## Share across packages

Depend on the library and import its `lib.buri` re-exports. A schema can `import` only schemas in the same rule.

See [text format files](./textproto.md) for `.txtpb` values and [`proto.md`](../reference/build/proto.md) for the full wire and JSON mapping.
