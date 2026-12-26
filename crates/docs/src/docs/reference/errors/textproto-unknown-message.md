---
title: A text format file names a message its schema declares
message: '`{file}` declares no message `{message}`'
fix: name a message the schema declares, by its name or with its package as in `pkg.Config`
reproduction: none
---
# A text format file names a message its schema declares

```textproto fail code=textproto-unknown-message repo=cli/tests/docs/repositories/deploy file=lib/deploy/server.txtpb
# proto-file: server.proto
# proto-message: Sever
```

In a contract's `type_schema`, separate the schema file and message with `:` (for example, `server.proto:Server`).
