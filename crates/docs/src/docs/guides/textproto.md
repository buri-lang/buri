# Check text format files against a message

List a `.txtpb` file in a generator's `inputs` to check it against its Protobuf message during builds, tests, lints, and editing.

```textproto schema=build repo=cli/tests/docs/repositories/textproto-guide file=lib/deploy/BUILD.buri
library {
    generators: [{ tool: "textproto", inputs: ["server.txtpb"] }]
}
```

```textproto repo=cli/tests/docs/repositories/textproto-guide file=lib/deploy/server.txtpb
# proto-file: server.proto
# proto-message: Server

name: "api"
ports: [80, 443]
limits {
    cpu: 0.5
}
```

```proto
// lib/deploy/server.proto
edition = "2026";

package deploy.v1;

message Server {
    string name = 1;
    repeated int32 ports = 2;
    Limits limits = 3;

    message Limits {
        float cpu = 1;
    }
}
```

Errors stop the generator:

```text
error: `ports` is of type `int32`, and this is not a whole number [textproto-invalid-value]
 --> lib/deploy/server.txtpb:5:13
  |
5 | ports: [80, "443"]
  |             ^^^^^
  |
  = fix: write a whole number
```

## Which files

Buri checks `.txtpb` and `.textproto` files listed in `inputs`. Add extensions in `REPO.buri`:

```textproto schema=repo
language {
    name: "textproto"
    extensions: [".pbtxt"]
}
```

## The header

Standalone files require `# proto-file:` and `# proto-message:` above the first field ([spec](https://protobuf.dev/reference/protobuf/textformat-spec/#header)). Missing headers raise [`textproto-missing-header`](../reference/errors/textproto-missing-header.md).

- `proto-file`: relative or `//` repo path. URLs and outside paths raise [`schema-outside-repository`](../reference/errors/schema-outside-repository.md).
- `proto-message`: relative to `package`, or fully qualified (`deploy.v1.Server`).
- `# proto-import:` is rejected. Use schema `import` statements instead.
- Tools with a [contract](../reference/build/tools.md#input-contracts) may omit the header, or match the contract.

## Validation rules

Schemas follow [`proto`](./proto.md) rules. Values must match declared field names and types (including `inf`/`nan` floats and enum names or numbers), set non-`repeated` fields once without lists, and set at most one `oneof` case. Extensions and `Any` fields (`[name]`) raise [`textproto-unsupported`](../reference/errors/textproto-unsupported.md).

## Formatting

`buri format` writes one field per line with `.buri` indentation, keeps comments and literal spellings, normalizes `< >` to `{ }`, strips trailing `,` and `;`, and skips unparseable files (`--check` reports them):

```textproto repo=cli/tests/docs/repositories/deploy file=lib/deploy/server.txtpb
# proto-file: server.proto
# proto-message: Server
name: "api"
ports: [80, 443]
limits {
    cpu: 0.5
}
history: [{ cpu: 0.25 }, { cpu: 0.75 }]
```

## Generating its value

The `textproto` generator emits a module with the message types and parsed value:

```buri repo=cli/tests/docs/repositories/textproto-guide file=lib/deploy/lib.buri
from "//lib/deploy/server.txtpb" import { Server, server };
```

The value exports as a camelCase `let` from the file stem (`server: Server`). Types follow [`proto`](../reference/build/proto.md); list imported schemas under `proto`. Contract [tools](../reference/build/tools.md#input-contracts) receive the same types and values.
