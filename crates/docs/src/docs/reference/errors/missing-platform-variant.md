---
title: An output names a variant its platform requires
message: '`{platform}` needs a variant'
note: 'available: {variants}'
fix: 'add `variant: "{example}"`'
reproduction: none
---
# An output names a variant its platform requires

```text
error: `//platform/lambda` needs a variant [missing-platform-variant]
```

```textproto schema=build
binary {
    outputs: [{ platform: "//platform/lambda", variant: "linux-arm64" }]
}
```

Platforms with `variant_required: true` require an explicit variant, whereas the built-in `native` platform defaults to the host target.
