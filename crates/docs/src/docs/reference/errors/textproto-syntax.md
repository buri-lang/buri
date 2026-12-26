---
title: A text format file parses
message: '{problem}'
fix: '{remedy}'
reproduction: none
---
# A text format file parses

```textproto fail code=textproto-syntax repo=cli/tests/docs/repositories/deploy file=lib/deploy/server.txtpb
# proto-file: server.proto
# proto-message: Server
name: "api"
ports: [80 443]
```

```text
error: expected `,` or `]`, found `443` [textproto-syntax]
 --> lib/deploy/server.txtpb:4:12
```

The parser stops at the first error. Use `:` for scalars, `{ ... }` or `< ... >` for messages, and `,` between list items.
