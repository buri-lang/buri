---
title: The text format reader refuses what it cannot read
message: '{construct} is not supported'
note: '{reason}'
fix: '{remedy}'
reproduction: none
---
# The text format reader refuses what it cannot read

```textproto fail code=textproto-unsupported repo=cli/tests/docs/repositories/deploy file=lib/deploy/server.txtpb
# proto-file: server.proto
# proto-message: Server
# proto-import: other.proto
[pkg.ext]: 1
[type.googleapis.com/pkg.Point] { x: 1 }
```

Remove `# proto-import:` headers because `proto-file` already loads the schema's imports. Extensions and expanded `Any` fields (`[name]`) are not supported.
