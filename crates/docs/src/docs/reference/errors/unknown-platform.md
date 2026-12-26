---
title: A platform is bundled or a repository's `platform` rule
message: '`{platform}` is not a platform'
note: the platforms bundled with the toolchain are `"native"`, `"node"` and `"web"`, and a repository's own is a `//platform/` label
fix: name one of them
reproduction: none
---
# A platform is bundled or a repository's `platform` rule

```text
error: `//platform/workr` is not a platform [unknown-platform]
```

```textproto schema=build
binary {
    outputs: [{ platform: "node" }, { platform: "//platform/worker" }]
}
```

See [`platform` rules](../build/platforms.md) for custom `//platform/` labels.
