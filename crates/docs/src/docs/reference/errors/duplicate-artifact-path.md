---
title: Each artifact has its own path
message: 'two artifacts of {target} write `{path}`'
note: '{note}'
fix: '{fix}'
reproduction: none
---
# Each artifact has its own path

```text
error: two artifacts of //cmd/app write `.buri/out/web/cmd/app/main.mjs` [duplicate-artifact-path]
```

Remove the duplicate output:

```textproto schema=build
binary {
    outputs: [{ platform: "web" }]
}
```

Set distinct `artifact_name` values when a target declares multiple outputs for the same single-entry platform.
