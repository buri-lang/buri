# Enforce policy with tags

Use tags to prevent incompatible code from sharing a target or to restrict targets to specific platforms.

## Declare the vocabulary

Declare each tag once in `REPO.buri`:

```textproto schema=repo
tag {
    name: "net"
    doc: "opens sockets"

    requires {
        backends: [NATIVE]
    }
}

tag {
    name: "sandboxed"
    doc: "runs untrusted input and may not reach the network"

    forbids {
        tags: ["net"]
    }
}
```

Diagnostics print `doc`, so write it as a policy statement. Declare `forbids` on one side; the rule is symmetric.

## Label the targets

Attach tags in `BUILD.buri` (undeclared tags raise `unknown-tag`):

```textproto schema=build
# libs/socket/BUILD.buri
library {
    sources: ["socket.buri"]
    tags: ["net"]
    visibility: ["//visibility:public"]
}
```

```textproto schema=build
# apps/scan/BUILD.buri
binary {
    dependencies: ["//libs/socket"]
    tags: ["sandboxed"]

    outputs: [{ platform: "native", variant: "macos-arm64" }]
}
```

## Watch it fail

```text
$ buri build //apps/scan
error: //apps/scan cannot contain both "net" and "sandboxed" code [tag-conflict]
 --> apps/scan/BUILD.buri:3:12
  |
3 |     tags: ["sandboxed"]
  |            ^^^^^^^^^^^
  |
  = "net" is carried by //libs/socket
        reached by: //apps/scan -> //libs/socket
  = "sandboxed" is carried by //apps/scan itself
  = "net": opens sockets
  = "sandboxed": runs untrusted input and may not reach the network
  = fix: drop one of the two dependencies, or split //apps/scan into a target per side
```

Buri checks every library and binary and prints the dependency path causing the conflict.

## Ask before you build

Query effective tags and paths without compiling:

```text
$ buri query 'tags(//apps/scan)'
net  (//libs/socket)
sandboxed  (//apps/scan)

$ buri query 'path(//apps/scan, //libs/socket)'
//apps/scan
  -> //libs/socket          apps/scan/BUILD.buri:2
```

## Restrict a tag to platforms

`requires { backends: [...] }` narrows allowed backends across dependencies. Requesting a `node` output with `net` fails:

```text
error: //apps/scan cannot be built for node [platform-violation]
  = //libs/socket is tagged "net", which requires backends NATIVE
  = reached by: //apps/scan -> //libs/socket
  = "net": opens sockets
  = fix: drop the node output, or widen the tag's `requires` in REPO.buri
```

Check remaining platforms with `buri query 'platforms(//apps/scan)'`. Use `forbids { backends: [JS] }` or `forbids { platforms: ["web"] }` to exclude specific platforms.

See [`tags.md`](../reference/build/tags.md) for full semantics, and use `visibility` to control direct dependencies.
