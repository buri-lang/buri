---
title: A tool has the entry point it is asked for
message: '`{tool}` has no `{entry}` entry point'
note: a `generators` entry runs its tool's `generate`, and a language's `check`, `format` and `generate` each run the entry point of that name
fix: 'add `{entry} {{}}` to the `tool` rule and export `{entry}` from its `tool.buri`, or name a tool that has one'
reproduction: none
---
# A tool has the entry point it is asked for

```textproto schema=build
tool {
    check {}
    format {}
}
```

The built-in `json`, `proto`, and `textproto` tools provide `check`, `format`, and `generate`.
