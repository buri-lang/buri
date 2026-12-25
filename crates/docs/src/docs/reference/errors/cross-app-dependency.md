---
title: An app reaches only its own packages and shared ones
message: '{from} {reaches} {to}, which belongs to another app'
label: another app
note: code under apps/{app}/ reaches only that app and packages outside apps/
fix: move the code both apps need out of {to} into a library under libs/, and depend on that instead
reproduction: none
---
# An app reaches only its own packages and shared ones

```text
error: //apps/web depends on //apps/api, which belongs to another app [cross-app-dependency]
```

```textproto schema=build
# apps/web/BUILD.buri
binary {
    dependencies: ["//apps/api"]
    outputs: [{ platform: "node" }]
}
```

App isolation overrides `visibility`, and shared packages cannot depend on an app either ([`shared-depends-on-app`](./shared-depends-on-app.md)).

Move shared code to a library under `libs/`:

```textproto schema=build
# apps/web/BUILD.buri
binary {
    dependencies: ["//libs/greeting"]
    outputs: [{ platform: "node" }]
}
```
