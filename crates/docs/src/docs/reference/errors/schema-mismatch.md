---
title: A file under a contract has the contract's schema
message: '`"$schema": "{schema}"` is not `{contract}`, the schema the tool reading this file checks it against'
note: 'under a contract a file may leave out `"$schema"`, or name the same schema'
fix: 'delete `"$schema"`, or name `{contract}`'
reproduction: none
---
# A file under a contract has the contract's schema

```json
{ "$schema": "orders.schema.json", "tables": [] }
```

```textproto fail code=schema-mismatch repo=cli/tests/docs/repositories/textproto-contract file=lib/routes/routes.txtpb
# proto-file: other.proto
# proto-message: Route
```

Two tools with different contracts also trigger this error if both read the same file.
