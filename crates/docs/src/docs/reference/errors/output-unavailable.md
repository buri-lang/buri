---
title: A build that selects no output skips the ones this host cannot build
severity: warning
message: skipped the `{selector}` output of {target}, which this host cannot build
fix: build it on a host that can, or run `buri build {target} --output={selector}` to see why
reproduction: none
---
# A build that selects no output skips the ones this host cannot build

```text
warning: skipped the `native/linux-x86_64` output of //cmd/server, which this host cannot build [output-unavailable]
```

A plain `buri build` skips outputs this host cannot build: macOS outputs on non-macOS hosts, and Linux outputs using networking or cryptography on macOS. Passing `--output` fails with an error instead of skipping.
