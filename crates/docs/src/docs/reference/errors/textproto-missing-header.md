---
title: A text format file names its message
message: this file has no {missing} header
note: a text format file a build reads is checked against its message before any generator reads it
fix: 'start the file with `# proto-file: <schema path>` and `# proto-message: <Message>`: a path relative to this file, or a `//` path'
reproduction: none
---
# A text format file names its message

```textproto repo=cli/tests/docs/repositories/deploy file=lib/deploy/server.txtpb
# proto-file: server.proto
# proto-message: Server
name: "api"
```

`proto-message` accepts a bare name or a package-qualified name like `deploy.v1.Server`. Files read by a tool with a [contract](../build/tools.md#input-contracts) may omit both headers.
