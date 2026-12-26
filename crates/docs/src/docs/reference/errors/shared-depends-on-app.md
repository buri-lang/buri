---
title: Shared code reaches no app
message: '{from} {reaches} {to}, which belongs to an app'
label: an app's package
note: an app's packages are for that app alone, and {from} lives outside apps/
fix: move the code {from} needs out of {to} into a library under libs/, and depend on that instead
reproduction: none
---
# Shared code reaches no app

```text
error: //libs/bridge depends on //apps/api, which belongs to an app [shared-depends-on-app]
```

```textproto schema=build
# libs/bridge/BUILD.buri
library {
    dependencies: ["//apps/api"]
    visibility: ["//visibility:public"]
}
```

Shared packages outside `apps/` cannot depend on any app package, regardless of `visibility`. Move shared code into `libs/`:

```textproto schema=build
# libs/bridge/BUILD.buri
library {
    dependencies: ["//libs/greeting"]
    visibility: ["//visibility:public"]
}
```
