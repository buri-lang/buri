## What it does

Prints the toolchain version on one line. Works outside a repository.

```sh
buri version
```

```text
buri 0.3.48
```

Release builds print their version; builds from source print `0.0.0-dev`.

`--verbose` appends the executable's linker build ID (`LC_UUID` on macOS, GNU build ID on Linux) to distinguish builds of the same version in bug reports. See [`repo-config.md`](../build/repo-config.md#what-is-not-here).
