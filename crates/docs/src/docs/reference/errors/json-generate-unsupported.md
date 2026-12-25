---
title: `json` makes types for the JSON languages alone
message: `json` makes types for the JSON languages alone, so it can't be `{language}`'s `generate`
fix: give {extensions} to `json`, `jsonc` or `json5` instead, or name a tool of your own whose `generate` answers `typesOf`
reproduction: none
---
# `json` makes types for the JSON languages alone

```textproto schema=repo
language {
    name: "jsonc"
    extensions: [".conf"]
}
```

Custom languages can use `json` for `check` and `format`, but type generation works only on `json`, `jsonc`, and `json5`.
